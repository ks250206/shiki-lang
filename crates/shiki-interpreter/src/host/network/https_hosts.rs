//! HTTPS destinations that a policy grants by host name (ADR 0472). The host
//! resolves the name, refuses internal addresses and connects to an address
//! it has just checked, so no other part of the program sees or replaces it.
//! The native host provider compiles this file too (ADR 0349).
use super::canonical;
use crate::host::{Error, Result};
use serde::Deserialize;
use std::{
    collections::BTreeSet,
    net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr},
    time::Duration,
};
use tokio::{net::TcpStream, time::timeout};

/// What tells such a destination from a numeric one, in exactly this spelling.
const SCHEME: &str = "https://";
/// More addresses than a name needs. The rest is not tried.
const ADDRESSES: usize = 16;

/// `hostname[:port]` as a lowercase name and its port, 443 without one (ADR
/// 0459). A numeric last label is refused: resolvers accept other spellings
/// of an IPv4 address there.
fn parse(authority: &str) -> Option<(String, u16)> {
    let (host, port) = authority.rsplit_once(':').unwrap_or((authority, "443"));
    let number = port.parse::<u16>().ok()?;
    let last = host.rsplit('.').next()?.to_ascii_lowercase();
    let hex = last
        .strip_prefix("0x")
        .is_some_and(|s| s.bytes().all(|c| c.is_ascii_hexdigit()));
    let labels = host.split('.').all(|label| {
        (1..=63).contains(&label.len())
            && !label.starts_with('-')
            && !label.ends_with('-')
            && label
                .bytes()
                .all(|c| c.is_ascii_alphanumeric() || c == b'-')
    });
    (labels
        && host.len() <= 253
        && last.bytes().any(|c| c.is_ascii_alphabetic())
        && !hex
        && number != 0
        && number.to_string() == port)
        .then(|| (host.to_ascii_lowercase(), number))
}

/// The key that a grant and a destination share, with the default port.
pub fn https_key(authority: &str) -> Option<String> {
    parse(authority).map(|(name, port)| format!("{name}:{port}"))
}

/// The `https_hosts` of a policy, as keys.
#[derive(Default, Deserialize)]
#[serde(try_from = "Vec<String>")]
pub(in crate::host) struct HttpsHosts(BTreeSet<String>);

impl TryFrom<Vec<String>> for HttpsHosts {
    type Error = &'static str;

    fn try_from(hosts: Vec<String>) -> std::result::Result<Self, Self::Error> {
        let mut keys = BTreeSet::new();
        for host in &hosts {
            let key = https_key(host).ok_or("expected an HTTPS hostname[:port]")?;
            if !keys.insert(key) {
                return Err("duplicate HTTPS authority");
            }
        }
        Ok(Self(keys))
    }
}

/// A granted name and port. Only `HttpsHosts::target` makes one.
pub(crate) struct Target {
    pub(crate) name: String,
    port: u16,
}

impl HttpsHosts {
    /// None when `address` does not name a host by `https://`.
    pub(in crate::host) fn target(&self, op: &str, address: &str) -> Option<Result<Target>> {
        let authority = address.strip_prefix(SCHEME)?;
        Some(match parse(authority) {
            None => Err("expected an HTTPS hostname[:port]".into()),
            Some((name, port)) if self.0.contains(&format!("{name}:{port}")) => {
                Ok(Target { name, port })
            }
            Some(_) => Err(format!("permission denied: {op}").into()),
        })
    }
}

impl Target {
    /// The Host header and the authority of HTTP/2.
    pub(crate) fn authority(&self) -> String {
        match self.port {
            443 => self.name.clone(),
            port => format!("{}:{port}", self.name),
        }
    }

    /// Resolve the name once and connect to one of the addresses of that
    /// answer. `network` grants an internal address together with its port.
    pub(crate) async fn connect(
        &self,
        op: &str,
        network: &[SocketAddr],
        limit: Duration,
    ) -> Result<(TcpStream, SocketAddr)> {
        let found = tokio::net::lookup_host((self.name.as_str(), self.port)).await?;
        let addresses = permitted(found, network);
        if addresses.is_empty() {
            return Err(format!(
                "permission denied: {op}: '{}' has no public address; grant an internal one with network",
                self.name
            )
            .into());
        }
        // One address that does not answer leaves time for the others. The
        // caller bounds the whole operation.
        let share = limit / addresses.len() as u32;
        let mut last: Error = "timeout or cancellation".into();
        for address in addresses {
            match timeout(share, TcpStream::connect(address)).await {
                Ok(Ok(stream)) => return Ok((stream, address)),
                Ok(Err(error)) => last = error.into(),
                Err(_) => {}
            }
        }
        Err(last)
    }
}

/// The addresses of an answer that a hostname grant may reach, in its order.
fn permitted(
    found: impl IntoIterator<Item = SocketAddr>,
    network: &[SocketAddr],
) -> Vec<SocketAddr> {
    let mut addresses = Vec::new();
    // An answer can hold an IPv4 address as ::ffff:a.b.c.d.
    for address in found.into_iter().map(canonical) {
        let allowed =
            public(address.ip()) || network.iter().any(|grant| canonical(*grant) == address);
        if allowed && !addresses.contains(&address) {
            addresses.push(address);
        }
    }
    addresses.truncate(ADDRESSES);
    addresses
}

/// Whether an address belongs to the public Internet, by the special-purpose
/// registries of IANA (RFC 6890). Whatever is not known to be public is not.
fn public(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(ip) => public_v4(ip),
        IpAddr::V6(ip) => public_v6(ip),
    }
}

fn public_v4(ip: Ipv4Addr) -> bool {
    !matches!(
        ip.octets(),
        // This network, private, shared, loopback and link-local.
        [0 | 10 | 127, ..]
            | [100, 64..=127, ..]
            | [169, 254, ..]
            | [172, 16..=31, ..]
            | [192, 168, ..]
            // Protocol assignments, documentation, 6to4 relays, benchmarks.
            | [192, 0, 0 | 2, _]
            | [192, 88, 99, _]
            | [198, 18 | 19, ..]
            | [198, 51, 100, _]
            | [203, 0, 113, _]
            // Multicast, reserved and broadcast.
            | [224..=255, ..]
    )
}

fn public_v6(ip: Ipv6Addr) -> bool {
    match ip.segments() {
        // NAT64 (RFC 6052) reaches the IPv4 address in the last 32 bits.
        [0x64, 0xff9b, 0, 0, 0, 0, high, low] => {
            public_v4(Ipv4Addr::from(u32::from(high) << 16 | u32::from(low)))
        }
        // Protocol assignments with Teredo, documentation and 6to4.
        [0x2001, 0..=0x1ff | 0xdb8, ..] | [0x2002, ..] | [0x3fff, 0..=0xfff, ..] => false,
        // The only block that IANA hands out as global unicast. Loopback,
        // unique local, link-local and multicast lie outside.
        [first, ..] => first & 0xe000 == 0x2000,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn hosts(names: &[&str]) -> std::result::Result<HttpsHosts, String> {
        serde_json::from_value(serde_json::json!(names)).map_err(|e| e.to_string())
    }

    #[test]
    fn keys_are_lowercase_names_with_a_port() {
        for (authority, key) in [
            ("api.test", "api.test:443"),
            ("API.Test:443", "api.test:443"),
            ("api.test:8443", "api.test:8443"),
            ("localhost:1", "localhost:1"),
            ("xn--bcher-kva.test", "xn--bcher-kva.test:443"),
            ("0xzz.test", "0xzz.test:443"),
            ("1.example", "1.example:443"),
        ] {
            assert_eq!(https_key(authority).as_deref(), Some(key), "{authority}");
        }
        let label = "a".repeat(64);
        let long = format!("{}a", "a.".repeat(127));
        for authority in [
            "",
            ".",
            "api.test.",
            ".api.test",
            "api..test",
            "-api.test",
            "api-.test",
            "api_v1.test",
            "*.test",
            "api.test:",
            "api.test:0",
            "api.test:0443",
            "api.test:+443",
            "api.test:65536",
            "api.test:443:443",
            "api.test/",
            "api.test?x",
            "api.test#x",
            "user@api.test",
            "https://api.test",
            " api.test",
            "api.test ",
            "b\u{fc}cher.test",
            "api.test%2e",
            "127.0.0.1",
            "127.1",
            "2130706433",
            "0x7f000001",
            "0177.0.0.1",
            "api.0x7f",
            "api.0x",
            "[::1]",
            "[::1]:443",
            "::1",
            &label,
            &long,
        ] {
            assert_eq!(https_key(authority), None, "{authority}");
        }
        assert!(hosts(&["a.test", "b.test:1"]).is_ok());
        for bad in [["a.test", "A.test:443"], ["a.test", "*.test"]] {
            assert!(hosts(&bad).is_err(), "{bad:?}");
        }
    }

    #[test]
    fn a_target_needs_the_scheme_and_the_exact_grant() {
        let hosts = hosts(&["api.test", "files.test:8443"]).unwrap();
        let target = |address: &str| match hosts.target("Http.request", address) {
            None => "numeric".to_owned(),
            Some(Ok(target)) => target.authority(),
            Some(Err(error)) => error.to_string(),
        };
        assert_eq!(target("https://API.test"), "api.test");
        assert_eq!(target("https://api.test:443"), "api.test");
        assert_eq!(target("https://files.test:8443"), "files.test:8443");
        for denied in [
            "https://api.test:80",
            "https://files.test",
            "https://www.api.test",
            "https://test",
        ] {
            assert_eq!(
                target(denied),
                "permission denied: Http.request",
                "{denied}"
            );
        }
        for invalid in [
            "https://api.test/",
            "https://api.test@evil.test",
            "https://127.0.0.1",
            "https://",
        ] {
            assert_eq!(target(invalid), "expected an HTTPS hostname[:port]");
        }
        for numeric in [
            "HTTPS://api.test",
            "http://api.test",
            "api.test:443",
            "192.0.2.1:443",
        ] {
            assert_eq!(target(numeric), "numeric");
        }
    }

    #[test]
    fn only_global_unicast_addresses_are_public() {
        for ip in [
            "1.1.1.1",
            "9.255.255.255",
            "100.63.255.255",
            "100.128.0.0",
            "172.15.255.255",
            "172.32.0.0",
            "192.0.1.1",
            "198.17.255.255",
            "198.20.0.0",
            "223.255.255.255",
            "2606:4700::1111",
            "2001:200::1",
            "2001:4860:4860::8888",
            "64:ff9b::101:101",
        ] {
            assert!(public(ip.parse().unwrap()), "{ip}");
        }
        for ip in [
            "0.0.0.0",
            "10.0.0.1",
            "100.64.0.1",
            "100.100.100.200",
            "127.0.0.1",
            "127.255.255.254",
            "169.254.169.254",
            "172.16.0.1",
            "172.31.255.255",
            "192.0.0.170",
            "192.0.2.1",
            "192.88.99.1",
            "192.168.1.1",
            "198.18.0.1",
            "198.19.255.255",
            "198.51.100.1",
            "203.0.113.7",
            "224.0.0.1",
            "240.0.0.1",
            "255.255.255.255",
            "::",
            "::1",
            "::7f00:1",
            "::ffff:127.0.0.1",
            "::ffff:1.1.1.1",
            "64:ff9b::7f00:1",
            "64:ff9b::a9fe:a9fe",
            "64:ff9b:1::1",
            "100::1",
            "2001::1",
            "2001:db8::1",
            "2002:7f00:1::",
            "3fff::1",
            "fc00::1",
            "fd00:ec2::254",
            "fe80::1",
            "fec0::1",
            "ff02::1",
        ] {
            assert!(!public(ip.parse().unwrap()), "{ip}");
        }
    }

    /// A name that answers with internal addresses, alone or among others,
    /// never leads to one that `network` does not name with its port.
    #[test]
    fn answers_are_filtered_before_a_connection() {
        let parse = |list: &[&str]| -> Vec<SocketAddr> {
            list.iter().map(|a| a.parse().unwrap()).collect()
        };
        let answer = parse(&[
            "[::ffff:127.0.0.1]:443",
            "169.254.169.254:443",
            "[::ffff:1.1.1.1]:443",
            "1.1.1.1:443",
            "10.0.0.5:443",
            "[fd00::1]:443",
        ]);
        let check = |network: &[&str], expected: &[&str]| {
            assert_eq!(
                permitted(answer.clone(), &parse(network)),
                parse(expected),
                "{network:?}"
            );
        };
        check(&[], &["1.1.1.1:443"]);
        check(&["10.0.0.5:8443", "127.0.0.1:80"], &["1.1.1.1:443"]);
        check(&["10.0.0.5:443"], &["1.1.1.1:443", "10.0.0.5:443"]);
        check(
            &["127.0.0.1:443", "[fd00::1]:443"],
            &["127.0.0.1:443", "1.1.1.1:443", "[fd00::1]:443"],
        );
        assert!(permitted(parse(&["127.0.0.1:443", "[::1]:443"]), &[]).is_empty());
    }
}
