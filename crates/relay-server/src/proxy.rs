//! Whose address a request has, behind proxies that are trusted to say so.

use axum::http::HeaderMap;
use std::net::IpAddr;

/// The header that a proxy adds the address of its caller to.
const FORWARDED: &str = "x-forwarded-for";

/// An address, or the network of the first `bits` of it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Network {
    address: IpAddr,
    bits: u8,
}

fn number(address: IpAddr) -> (u128, u8) {
    match address {
        IpAddr::V4(v4) => (u128::from(u32::from(v4)), 32),
        IpAddr::V6(v6) => (u128::from(v6), 128),
    }
}

impl Network {
    /// `10.0.0.1`, `10.0.0.0/8` or `fd00::/8`. IPv4 written as IPv6 is IPv4, without
    /// a `/`.
    fn parse(text: &str) -> Option<Self> {
        let (address, bits) = match text.split_once('/') {
            Some((address, bits)) => {
                let address: IpAddr = address.parse().ok()?;
                if address != address.to_canonical() || !bits.bytes().all(|b| b.is_ascii_digit()) {
                    return None;
                }
                (address, Some(bits.parse().ok()?))
            }
            None => (text.parse::<IpAddr>().ok()?.to_canonical(), None),
        };
        let size = number(address).1;
        let bits = bits.unwrap_or(size);
        (bits <= size).then_some(Self { address, bits })
    }

    fn holds(&self, address: IpAddr) -> bool {
        let ((network, size), (other, other_size)) = (number(self.address), number(address));
        let rest = u32::from(size - self.bits);
        size == other_size && network.checked_shr(rest) == other.checked_shr(rest)
    }
}

/// The networks of a list, with commas or spaces between them.
pub fn networks(list: &str) -> Result<Vec<Network>, String> {
    list.split([',', ' '])
        .filter(|part| !part.is_empty())
        .map(|part| {
            Network::parse(part)
                .ok_or_else(|| format!("{part} is not an address or a network such as 10.0.0.0/8"))
        })
        .collect()
}

/// The address of the client. Only a peer that is trusted is believed about it: the
/// client is then the rightmost address of `X-Forwarded-For` that is not itself
/// trusted, for everything left of that is what the client chose to send. Anything
/// that cannot be read leaves the address of the peer.
pub(crate) fn client(peer: IpAddr, headers: &HeaderMap, trusted: &[Network]) -> IpAddr {
    let peer = peer.to_canonical();
    let known = |address| trusted.iter().any(|n| n.holds(address));
    if !known(peer) {
        return peer;
    }
    // Several lines of one header are one list.
    for line in headers.get_all(FORWARDED).iter().rev() {
        let Ok(line) = line.to_str() else {
            return peer;
        };
        for entry in line.rsplit(',') {
            let Ok(address) = entry.trim().parse::<IpAddr>() else {
                return peer;
            };
            let address = address.to_canonical();
            if !known(address) {
                return address;
            }
        }
    }
    peer
}

#[cfg(test)]
mod tests {
    use super::*;

    fn address(text: &str) -> IpAddr {
        text.parse().unwrap()
    }

    fn from(peer: &str, lines: &[&str], trusted: &str) -> IpAddr {
        let mut headers = HeaderMap::new();
        for line in lines {
            headers.append(FORWARDED, line.parse().unwrap());
        }
        client(address(peer), &headers, &networks(trusted).unwrap())
    }

    #[test]
    fn a_client_that_is_not_a_proxy_is_not_believed() {
        for trusted in ["", "10.0.0.1"] {
            let got = from("203.0.113.9", &["198.51.100.1"], trusted);
            assert_eq!(got, address("203.0.113.9"), "{trusted}");
        }
    }

    #[test]
    fn what_the_client_sent_itself_is_left_of_what_the_proxy_saw() {
        // The client claimed to be somebody else; the proxy added what it saw.
        let got = from("10.0.0.1", &["127.0.0.1, 203.0.113.9"], "10.0.0.1");
        assert_eq!(got, address("203.0.113.9"));
        // Also when it claimed to be a proxy, or sent what nobody can read.
        for claim in ["10.0.0.1, 203.0.113.9", "not an address, 203.0.113.9"] {
            assert_eq!(
                from("10.0.0.1", &[claim], "10.0.0.0/8"),
                address("203.0.113.9")
            );
        }
        // A header line of its own before the proxy's.
        let got = from("10.0.0.1", &["8.8.8.8", "203.0.113.9"], "10.0.0.1");
        assert_eq!(got, address("203.0.113.9"));
    }

    #[test]
    fn several_proxies_are_passed_from_the_right() {
        let chain = "203.0.113.9, 192.168.1.5, 10.2.3.4";
        let got = from("10.0.0.1", &[chain], "10.0.0.0/8, 192.168.0.0/16");
        assert_eq!(got, address("203.0.113.9"));
        let got = from("10.0.0.1", &[chain], "10.0.0.0/8");
        assert_eq!(got, address("192.168.1.5"));
    }

    #[test]
    fn what_cannot_be_read_leaves_the_peer() {
        for lines in [
            &[][..],
            &[""],
            &["203.0.113.9,"],
            &["203.0.113.9:4000"],
            &["[2001:db8::1]"],
            &["unknown"],
            &["203.0.113.9, junk"],
            // All of them proxies: nobody else is named.
            &["10.0.0.2, 10.0.0.3"],
        ] {
            assert_eq!(
                from("10.0.0.1", lines, "10.0.0.0/8"),
                address("10.0.0.1"),
                "{lines:?}"
            );
        }
    }

    #[test]
    fn ipv6_and_ipv4_in_ipv6() {
        let got = from("fd00::1", &["2001:db8::9, fd00::2"], "fd00::/8");
        assert_eq!(got, address("2001:db8::9"));
        // A socket that listens on both gives IPv4 peers in this shape.
        let got = from("::ffff:10.0.0.1", &["::ffff:203.0.113.9"], "10.0.0.0/8");
        assert_eq!(got, address("203.0.113.9"));
        let got = from("2001:db8::1", &["203.0.113.9"], "10.0.0.0/8");
        assert_eq!(got, address("2001:db8::1"));
    }

    #[test]
    fn the_list_is_checked_at_the_start() {
        assert_eq!(networks(" 10.0.0.1,fd00::/8  0.0.0.0/0").unwrap().len(), 3);
        for bad in [
            "10.0.0.0/33",
            "fd00::/129",
            "10.0.0/8",
            "proxy",
            "10.0.0.1/+8",
            "::ffff:10.0.0.0/104",
        ] {
            assert!(networks(bad).is_err(), "{bad}");
        }
    }
}
