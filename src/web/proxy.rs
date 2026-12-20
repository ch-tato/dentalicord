//! The client address behind a trusted reverse proxy.
//!
//! In production the app is reached through `tailscale serve` on the host and the
//! rootless Podman port forwarder, so the TCP peer is always an address on the container
//! network. Only when the peer is inside a configured trusted range is the address the
//! proxy appended to `X-Forwarded-For` (the rightmost entry) used instead; a header sent
//! by anyone else is ignored, so it cannot be used to forge the audit log.

use std::net::IpAddr;
use std::sync::OnceLock;

use axum::http::HeaderMap;

/// An address range such as `10.89.0.0/24` or `::1/128`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Cidr {
    addr: IpAddr,
    prefix: u8,
}

impl std::str::FromStr for Cidr {
    type Err = String;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        let bad = || format!("not an address range: {s}");
        let (addr, prefix) = match s.trim().split_once('/') {
            Some((a, p)) => (
                a.parse::<IpAddr>().map_err(|_| bad())?,
                Some(p.parse::<u8>().map_err(|_| bad())?),
            ),
            None => (s.trim().parse::<IpAddr>().map_err(|_| bad())?, None),
        };
        let max = if addr.is_ipv4() { 32 } else { 128 };
        let prefix = prefix.unwrap_or(max);
        if prefix > max {
            return Err(bad());
        }
        Ok(Cidr { addr, prefix })
    }
}

impl Cidr {
    pub fn contains(&self, ip: IpAddr) -> bool {
        let ip = match ip {
            IpAddr::V6(v6) => v6.to_ipv4_mapped().map_or(ip, IpAddr::V4),
            v4 => v4,
        };
        match (self.addr, ip) {
            (IpAddr::V4(net), IpAddr::V4(ip)) => {
                let mask = u32::MAX
                    .checked_shl(32 - u32::from(self.prefix))
                    .unwrap_or(0);
                u32::from(net) & mask == u32::from(ip) & mask
            }
            (IpAddr::V6(net), IpAddr::V6(ip)) => {
                let mask = u128::MAX
                    .checked_shl(128 - u32::from(self.prefix))
                    .unwrap_or(0);
                u128::from(net) & mask == u128::from(ip) & mask
            }
            _ => false,
        }
    }
}

static TRUSTED: OnceLock<Vec<Cidr>> = OnceLock::new();

/// Sets the trusted proxy ranges once, at server start. Empty: no proxy is trusted.
pub fn set_trusted(ranges: Vec<Cidr>) {
    let _ = TRUSTED.set(ranges);
}

/// The client address for a request from `peer`, using the configured ranges.
pub fn client_ip(headers: &HeaderMap, peer: Option<IpAddr>) -> Option<IpAddr> {
    client_ip_with(headers, peer, TRUSTED.get().map_or(&[], Vec::as_slice))
}

pub fn client_ip_with(
    headers: &HeaderMap,
    peer: Option<IpAddr>,
    trusted: &[Cidr],
) -> Option<IpAddr> {
    let peer = peer?;
    if !trusted.iter().any(|c| c.contains(peer)) {
        return Some(peer);
    }
    let forwarded = headers
        .get_all("x-forwarded-for")
        .iter()
        .filter_map(|v| v.to_str().ok())
        .flat_map(|v| v.split(','))
        .last()
        .and_then(|s| s.trim().parse::<IpAddr>().ok());
    Some(forwarded.unwrap_or(peer))
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]
    use super::*;

    fn ip(s: &str) -> IpAddr {
        s.parse().unwrap()
    }

    fn xff(v: &[&str]) -> HeaderMap {
        let mut h = HeaderMap::new();
        for s in v {
            h.append("x-forwarded-for", s.parse().unwrap());
        }
        h
    }

    #[test]
    fn ranges_parse_and_match() {
        let net: Cidr = "10.89.0.0/24".parse().unwrap();
        assert!(net.contains(ip("10.89.0.12")));
        assert!(net.contains(ip("::ffff:10.89.0.12")));
        assert!(!net.contains(ip("10.89.1.12")));
        assert!(!net.contains(ip("::1")));
        let one: Cidr = "127.0.0.1".parse().unwrap();
        assert!(one.contains(ip("127.0.0.1")) && !one.contains(ip("127.0.0.2")));
        let all: Cidr = "0.0.0.0/0".parse().unwrap();
        assert!(all.contains(ip("8.8.8.8")));
        let v6: Cidr = "fd00::/8".parse().unwrap();
        assert!(v6.contains(ip("fd12::1")) && !v6.contains(ip("fe80::1")));
        for bad in ["10.89.0.0/33", "nope", "10.89.0.0/x", "::/129"] {
            assert!(bad.parse::<Cidr>().is_err(), "{bad}");
        }
    }

    #[test]
    fn forwarded_address_only_from_a_trusted_peer() {
        let trusted = ["10.89.0.0/24".parse().unwrap()];
        let proxy = Some(ip("10.89.0.12"));
        // Rightmost entry: the one the trusted proxy appended.
        let h = xff(&["6.6.6.6, 100.64.0.5"]);
        assert_eq!(client_ip_with(&h, proxy, &trusted), Some(ip("100.64.0.5")));
        let h = xff(&["6.6.6.6", "100.64.0.5"]);
        assert_eq!(client_ip_with(&h, proxy, &trusted), Some(ip("100.64.0.5")));
        // Anyone else's header is ignored.
        let other = Some(ip("192.168.1.9"));
        assert_eq!(client_ip_with(&h, other, &trusted), other);
        // Nothing trusted: always the peer.
        assert_eq!(client_ip_with(&h, proxy, &[]), proxy);
        // Trusted peer without a usable header: the peer.
        assert_eq!(client_ip_with(&HeaderMap::new(), proxy, &trusted), proxy);
        assert_eq!(client_ip_with(&xff(&["junk"]), proxy, &trusted), proxy);
        assert_eq!(client_ip_with(&h, None, &trusted), None);
    }
}
