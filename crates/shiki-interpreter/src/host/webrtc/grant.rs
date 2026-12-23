//! The native host provider compiles this file too (ADR 0349).
use crate::host::Result;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr};

/// The granted ordered pair of loopback addresses.
pub(in crate::host) fn granted(
    grants: &[[SocketAddr; 2]],
    op: &str,
    left: &str,
    right: &str,
) -> Result<[SocketAddr; 2]> {
    let left = left.parse::<SocketAddr>()?;
    let right = right.parse::<SocketAddr>()?;
    let valid = |a: SocketAddr| {
        a.port() != 0
            && (a.ip() == IpAddr::V4(Ipv4Addr::LOCALHOST)
                || a.ip() == IpAddr::V6(Ipv6Addr::LOCALHOST))
    };
    if !valid(left)
        || !valid(right)
        || left.is_ipv4() != right.is_ipv4()
        || left.port() == right.port()
        || !grants.contains(&[left, right])
    {
        return Err(format!("permission denied: {op}").into());
    }
    Ok([left, right])
}
