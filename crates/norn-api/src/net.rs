use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};

use ipnet::{Ipv4Net, Ipv6Net};

const SPECIAL_IPV4: [Ipv4Net; 5] = [
    Ipv4Net::new_assert(Ipv4Addr::UNSPECIFIED, 8),
    Ipv4Net::new_assert(Ipv4Addr::new(100, 64, 0, 0), 10),
    Ipv4Net::new_assert(Ipv4Addr::new(192, 0, 0, 0), 24),
    Ipv4Net::new_assert(Ipv4Addr::new(198, 18, 0, 0), 15),
    Ipv4Net::new_assert(Ipv4Addr::new(240, 0, 0, 0), 4),
];

const SPECIAL_IPV6: [Ipv6Net; 15] = [
    Ipv6Net::new_assert(Ipv6Addr::UNSPECIFIED, 96),
    Ipv6Net::new_assert(Ipv6Addr::new(0, 0, 0, 0, 0, 0xffff, 0, 0), 96),
    Ipv6Net::new_assert(Ipv6Addr::new(0, 0, 0, 0, 0xffff, 0, 0, 0), 96),
    Ipv6Net::new_assert(Ipv6Addr::new(0x64, 0xff9b, 0, 0, 0, 0, 0, 0), 96),
    Ipv6Net::new_assert(Ipv6Addr::new(0x64, 0xff9b, 1, 0, 0, 0, 0, 0), 48),
    Ipv6Net::new_assert(Ipv6Addr::new(0x100, 0, 0, 0, 0, 0, 0, 0), 64),
    Ipv6Net::new_assert(Ipv6Addr::new(0x2001, 0, 0, 0, 0, 0, 0, 0), 32),
    Ipv6Net::new_assert(Ipv6Addr::new(0x2001, 2, 0, 0, 0, 0, 0, 0), 48),
    Ipv6Net::new_assert(Ipv6Addr::new(0x2001, 0x10, 0, 0, 0, 0, 0, 0), 28),
    Ipv6Net::new_assert(Ipv6Addr::new(0x2001, 0x20, 0, 0, 0, 0, 0, 0), 28),
    Ipv6Net::new_assert(Ipv6Addr::new(0x2001, 0xdb8, 0, 0, 0, 0, 0, 0), 32),
    Ipv6Net::new_assert(Ipv6Addr::new(0x2002, 0, 0, 0, 0, 0, 0, 0), 16),
    Ipv6Net::new_assert(Ipv6Addr::new(0x3fff, 0, 0, 0, 0, 0, 0, 0), 20),
    Ipv6Net::new_assert(Ipv6Addr::new(0xfc00, 0, 0, 0, 0, 0, 0, 0), 7),
    Ipv6Net::new_assert(Ipv6Addr::new(0xfec0, 0, 0, 0, 0, 0, 0, 0), 10),
];

#[must_use]
pub fn internal_ip(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(ip) => internal_ipv4(ip),
        IpAddr::V6(ip) => internal_ipv6(ip),
    }
}

#[must_use]
pub fn internal_host(host: &url::Host<&str>) -> bool {
    match host {
        url::Host::Domain(domain) => {
            const DOT_LOCALHOST: &[u8] = b".localhost";
            let domain = domain.trim_end_matches('.');
            let is_localhost_sub = domain.len() >= DOT_LOCALHOST.len()
                && domain
                    .as_bytes()
                    .get(domain.len().saturating_sub(DOT_LOCALHOST.len())..)
                    .is_some_and(|tail| tail.eq_ignore_ascii_case(DOT_LOCALHOST));
            domain.eq_ignore_ascii_case("localhost") || is_localhost_sub || !domain.contains('.')
        }
        url::Host::Ipv4(ip) => internal_ipv4(*ip),
        url::Host::Ipv6(ip) => internal_ipv6(*ip),
    }
}

#[must_use]
pub fn internal_ipv4(ip: Ipv4Addr) -> bool {
    ip.is_loopback()
        || ip.is_private()
        || ip.is_link_local()
        || ip.is_multicast()
        || SPECIAL_IPV4.iter().any(|net| net.contains(&ip))
}

#[must_use]
pub fn internal_ipv6(ip: Ipv6Addr) -> bool {
    ip.is_multicast()
        || ip.is_unicast_link_local()
        || SPECIAL_IPV6.iter().any(|net| net.contains(&ip))
}
