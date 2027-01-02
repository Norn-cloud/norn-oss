use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};
#[cfg(not(target_arch = "wasm32"))]
use std::net::{SocketAddr, ToSocketAddrs};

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

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PinRefusal {
    PortForbidden,
    ResolveFailed,
    AddressBlocked,
}

#[cfg(not(target_arch = "wasm32"))]
#[derive(Debug, Default, Clone, Copy)]
pub struct PinnedHttpsResolver;

#[cfg(not(target_arch = "wasm32"))]
impl PinnedHttpsResolver {
    pub fn resolve_public_https(host: &str, port: u16) -> Result<Vec<SocketAddr>, PinRefusal> {
        if port != 443 {
            return Err(PinRefusal::PortForbidden);
        }
        let host = strip_ip_brackets(host);
        if host.is_empty() {
            return Err(PinRefusal::ResolveFailed);
        }
        if let Ok(ip) = host.parse::<IpAddr>()
            && internal_ip(ip)
        {
            return Err(PinRefusal::AddressBlocked);
        }
        let mut addrs = (host, port)
            .to_socket_addrs()
            .map_err(|_err| PinRefusal::ResolveFailed)?;
        let mut pinned = Vec::new();
        for addr in addrs.by_ref() {
            if addr.port() != 443 || internal_ip(addr.ip()) {
                return Err(PinRefusal::AddressBlocked);
            }
            pinned.push(addr);
        }
        if pinned.is_empty() {
            return Err(PinRefusal::ResolveFailed);
        }
        Ok(pinned)
    }
}

#[cfg(all(feature = "http-server", not(target_arch = "wasm32")))]
impl ureq::unversioned::resolver::Resolver for PinnedHttpsResolver {
    fn resolve(
        &self,
        uri: &ureq::http::Uri,
        _config: &ureq::config::Config,
        _timeout: ureq::unversioned::transport::NextTimeout,
    ) -> Result<ureq::unversioned::resolver::ResolvedSocketAddrs, ureq::Error> {
        if uri.scheme_str() != Some("https") {
            return Err(ureq::Error::HostNotFound);
        }
        let host = uri.host().ok_or(ureq::Error::HostNotFound)?;
        let port = uri.port_u16().unwrap_or(443);
        let pinned =
            Self::resolve_public_https(host, port).map_err(|_refusal| ureq::Error::HostNotFound)?;
        pin_resolved(self, pinned)
    }
}

#[cfg(all(feature = "http-server", not(target_arch = "wasm32")))]
#[derive(Debug, Clone)]
pub struct FixedPinnedResolver {
    pinned: Vec<SocketAddr>,
}

#[cfg(all(feature = "http-server", not(target_arch = "wasm32")))]
impl FixedPinnedResolver {
    #[must_use]
    pub fn new(pinned: Vec<SocketAddr>) -> Self {
        Self { pinned }
    }
}

#[cfg(all(feature = "http-server", not(target_arch = "wasm32")))]
impl ureq::unversioned::resolver::Resolver for FixedPinnedResolver {
    fn resolve(
        &self,
        uri: &ureq::http::Uri,
        _config: &ureq::config::Config,
        _timeout: ureq::unversioned::transport::NextTimeout,
    ) -> Result<ureq::unversioned::resolver::ResolvedSocketAddrs, ureq::Error> {
        if uri.scheme_str() != Some("https") {
            return Err(ureq::Error::HostNotFound);
        }
        pin_resolved(self, self.pinned.clone())
    }
}

#[cfg(all(feature = "http-server", not(target_arch = "wasm32")))]
fn pin_resolved<R: ureq::unversioned::resolver::Resolver>(
    pin: &R,
    pinned: Vec<SocketAddr>,
) -> Result<ureq::unversioned::resolver::ResolvedSocketAddrs, ureq::Error> {
    for addr in &pinned {
        if addr.port() != 443 || internal_ip(addr.ip()) {
            return Err(ureq::Error::HostNotFound);
        }
    }
    let mut resolved = pin.empty();
    for addr in pinned.into_iter().take(16) {
        resolved.push(addr);
    }
    if resolved.is_empty() {
        Err(ureq::Error::HostNotFound)
    } else {
        Ok(resolved)
    }
}

#[cfg(not(target_arch = "wasm32"))]
fn strip_ip_brackets(host: &str) -> &str {
    host.strip_prefix('[')
        .and_then(|inner| inner.strip_suffix(']'))
        .unwrap_or(host)
}
