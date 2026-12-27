use std::net::{IpAddr, SocketAddr};

use axum::http::HeaderMap;
use ipnet::IpNet;

/// The address of the person making the request. `X-Forwarded-For` is read only when the
/// connection comes from a trusted proxy, and only as far left as trusted proxies vouch.
#[must_use]
pub fn client_ip(peer: IpAddr, headers: &HeaderMap, trusted: &[IpNet]) -> IpAddr {
    let peer = peer.to_canonical();
    let is_trusted = |ip: IpAddr| trusted.iter().any(|net| net.contains(&ip));
    if !is_trusted(peer) {
        return peer;
    }
    // Each proxy appends to the right, possibly as a header of its own.
    let hops = headers
        .get_all("x-forwarded-for")
        .iter()
        .rev()
        .flat_map(|value| value.as_bytes().rsplit(|b| *b == b','));
    for hop in hops {
        match parse(hop) {
            Some(ip) if is_trusted(ip) => {}
            Some(ip) => return ip,
            // Nothing left of an unreadable entry can be believed.
            None => break,
        }
    }
    peer
}

fn parse(hop: &[u8]) -> Option<IpAddr> {
    let hop = std::str::from_utf8(hop).ok()?.trim();
    hop.parse::<IpAddr>()
        .or_else(|_| hop.parse::<SocketAddr>().map(|a| a.ip()))
        .ok()
        .map(|ip| ip.to_canonical())
}

#[cfg(test)]
mod tests {
    use std::net::IpAddr;

    use axum::http::{HeaderMap, HeaderValue};
    use ipnet::IpNet;

    use super::client_ip;

    fn resolve(peer: &str, forwarded: &[&[u8]]) -> String {
        let trusted: Vec<IpNet> = ["10.0.0.0/8", "fd00::/8"]
            .iter()
            .map(|n| n.parse().expect("range"))
            .collect();
        let mut headers = HeaderMap::new();
        for value in forwarded {
            let value = HeaderValue::from_bytes(value).expect("header");
            headers.append("x-forwarded-for", value);
        }
        let peer: IpAddr = peer.parse().expect("address");
        client_ip(peer, &headers, &trusted).to_string()
    }

    #[test]
    fn the_header_counts_only_from_a_trusted_proxy() {
        assert_eq!(resolve("203.0.113.9", &[b"1.2.3.4"]), "203.0.113.9");
        assert_eq!(resolve("10.0.0.1", &[]), "10.0.0.1");
        assert_eq!(resolve("10.0.0.1", &[b"198.51.100.7"]), "198.51.100.7");
        assert_eq!(
            resolve("::ffff:10.0.0.1", &[b"198.51.100.7"]),
            "198.51.100.7"
        );
        assert_eq!(resolve("::ffff:203.0.113.9", &[]), "203.0.113.9");
    }

    #[test]
    fn spoofed_entries_left_of_the_client_are_ignored() {
        assert_eq!(
            resolve("10.0.0.1", &[b"1.1.1.1, 198.51.100.7, 10.0.0.2"]),
            "198.51.100.7"
        );
        assert_eq!(
            resolve("10.0.0.1", &[b"1.1.1.1", b"198.51.100.7", b"10.0.0.2"]),
            "198.51.100.7"
        );
        assert_eq!(resolve("10.0.0.1", &[b"10.0.0.3, 10.0.0.2"]), "10.0.0.1");
        assert_eq!(
            resolve("10.0.0.1", &[b"1.1.1.1, nonsense, 10.0.0.2"]),
            "10.0.0.1"
        );
        assert_eq!(resolve("10.0.0.1", &[b"1.1.1.1, \xff"]), "10.0.0.1");
    }

    #[test]
    fn ipv6_and_ports() {
        assert_eq!(resolve("fd00::1", &[b"2001:db8::5"]), "2001:db8::5");
        assert_eq!(resolve("fd00::1", &[b"[2001:db8::5]:4000"]), "2001:db8::5");
        assert_eq!(
            resolve("10.0.0.1", &[b"::ffff:198.51.100.7"]),
            "198.51.100.7"
        );
        assert_eq!(
            resolve("10.0.0.1", &[b"198.51.100.7, ::ffff:10.0.0.2"]),
            "198.51.100.7"
        );
    }
}
