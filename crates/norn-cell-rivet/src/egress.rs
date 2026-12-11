//! (NET-ADDR-1, EGRESS-PIN-1): the host's outbound clients. A source
//! sync's base URL is checked by its literal host when it is configured
//! (SYNC-URL-1, `norn_api::sources`), but a name can resolve to anything,
//! and again to something else at connect time. So the client a sync's
//! requests go out on resolves each name itself, refuses it when any address
//! it resolves to is internal (unless the operator lists the host in
//! `NORN_SOURCE_ALLOWED_HOSTS`), and connects only to the addresses it
//! checked: there is no second lookup to rebind. It uses no proxy (a proxy
//! would resolve the name again) and follows no redirect, as the connection
//! egress client does (`norn_cell_do::connections::egress`). A URL whose
//! host is an IP literal is never resolved, so this resolver never sees it;
//! it is covered by the configuration-time check of the base URL's literal
//! host (SYNC-URL-1), which refuses an internal address the operator does
//! not list.
//!
//! Every other outbound call (the issuer's keys, the analytics engine,
//! presigned storage reads) goes to an endpoint the operator configured, on
//! [`Outbound::any`].

use std::net::SocketAddr;
use std::sync::Arc;
use std::time::Duration;

use anyhow::{Context as _, Result, anyhow};
use reqwest::dns::{Addrs, Name, Resolve, Resolving};

/// A hung DNS lookup must not stall a source sync indefinitely.
const DNS_TIMEOUT: Duration = Duration::from_secs(5);
/// A source page or an uploaded object, read once and bounded.
const MAX_SOURCE_BODY: usize = 20 * 1024 * 1024;
/// One outbound source or storage request may take this long.
const SOURCE_FETCH_TIMEOUT: Duration = Duration::from_secs(30);

/// Perform exactly the request the cell planned, on `http`; the status,
/// `Link` header and bytes go back to the cell, unread here. A network
/// failure is status 0.
pub(crate) async fn perform(
    http: &reqwest::Client,
    planned: &str,
) -> (u16, Option<String>, Vec<u8>) {
    let Ok(planned) = serde_json::from_str::<serde_json::Value>(planned) else {
        return (0, None, Vec::new());
    };
    let Some(url) = planned.get("url").and_then(serde_json::Value::as_str) else {
        return (0, None, Vec::new());
    };
    let method = planned
        .get("method")
        .and_then(serde_json::Value::as_str)
        .and_then(|method| reqwest::Method::from_bytes(method.as_bytes()).ok())
        .unwrap_or(reqwest::Method::GET);
    let mut request = http.request(method, url).timeout(SOURCE_FETCH_TIMEOUT);
    if let Some(headers) = planned
        .get("headers")
        .and_then(serde_json::Value::as_object)
    {
        for (name, value) in headers {
            if let Some(value) = value.as_str() {
                request = request.header(name.as_str(), value);
            }
        }
    }
    if let Some(body) = planned.get("body").and_then(serde_json::Value::as_str) {
        request = request.body(body.to_owned());
    }
    match request.send().await {
        Ok(response) => {
            let status = response.status().as_u16();
            let link = response
                .headers()
                .get_all(reqwest::header::LINK)
                .iter()
                .filter_map(|value| value.to_str().ok())
                .collect::<Vec<_>>()
                .join(", ");
            let link = (!link.is_empty()).then_some(link);
            read_bounded(response, MAX_SOURCE_BODY)
                .await
                .map_or((413, None, Vec::new()), |bytes| (status, link, bytes))
        }
        Err(_error) => (0, None, Vec::new()),
    }
}

/// A response body counted as it arrives; `None` once it passes `limit` or
/// the transport fails.
pub(crate) async fn read_bounded(response: reqwest::Response, limit: usize) -> Option<Vec<u8>> {
    read_capped(response, limit).await.ok().flatten()
}

/// A response body counted as it arrives: `Ok(None)` once it passes `limit`,
/// `Err` when the transport fails mid-body.
///
/// # Errors
/// The transport failed before the body ended.
pub(crate) async fn read_capped(
    mut response: reqwest::Response,
    limit: usize,
) -> Result<Option<Vec<u8>>, reqwest::Error> {
    let mut bytes = Vec::new();
    while let Some(chunk) = response.chunk().await? {
        if bytes.len().saturating_add(chunk.len()) > limit {
            return Ok(None);
        }
        bytes.extend_from_slice(&chunk);
    }
    Ok(Some(bytes))
}

/// The host's outbound clients.
#[derive(Debug, Clone)]
pub struct Outbound {
    /// For the endpoints the operator configured.
    pub any: reqwest::Client,
    /// For a source sync's planned requests: resolved addresses checked and
    /// pinned.
    pub sources: reqwest::Client,
}

impl Outbound {
    /// The clients, the sync client listing the hosts of the
    /// `NORN_SOURCE_ALLOWED_HOSTS` value in `connect_vars` (a JSON object, as
    /// [`crate::config::HostConfig::connect_vars`]).
    ///
    /// # Errors
    /// The TLS backend failed to initialize, or the allowlist is malformed.
    pub fn new(connect_vars: &str) -> Result<Self> {
        let vars: serde_json::Value = serde_json::from_str(connect_vars).unwrap_or_default();
        let listed = vars
            .get(norn_api::sources::ALLOWED_HOSTS_VAR)
            .and_then(serde_json::Value::as_str)
            .map(norn_api::sources::allowed_host_list)
            .transpose()
            .map_err(|error| anyhow!(error))?
            .unwrap_or_default();
        Ok(Self {
            any: outbound_client()?,
            sources: pinned_client(listed)?,
        })
    }
}

/// An outbound client that never follows a redirect.
///
/// # Errors
/// The TLS backend failed to initialize.
pub fn outbound_client() -> Result<reqwest::Client> {
    reqwest::Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .build()
        .context("build the outbound HTTP client")
}

/// A client that resolves every name itself, refusing one that resolves to
/// an internal address unless `listed` names it, and connects only to the
/// addresses it checked; with no proxy and no redirects.
///
/// # Errors
/// The TLS backend failed to initialize.
pub fn pinned_client(listed: Vec<String>) -> Result<reqwest::Client> {
    reqwest::Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .no_proxy()
        .dns_resolver(Arc::new(Pinned {
            listed: Arc::from(listed),
        }))
        .build()
        .context("build the source sync HTTP client")
}

/// Resolves a name and hands the connector only addresses it checked.
struct Pinned {
    listed: Arc<[String]>,
}

impl Resolve for Pinned {
    fn resolve(&self, name: Name) -> Resolving {
        let listed = Arc::clone(&self.listed);
        Box::pin(async move {
            let host = name.as_str().to_owned();
            let resolved: Vec<SocketAddr> =
                tokio::time::timeout(DNS_TIMEOUT, tokio::net::lookup_host((host.as_str(), 0)))
                    .await
                    .map_err(|_elapsed| format!("{host} DNS lookup timed out"))??
                    .collect();
            let checked = checked(&host, resolved, &listed)?;
            let addrs: Addrs = Box::new(checked.into_iter());
            Ok::<_, Box<dyn std::error::Error + Send + Sync>>(addrs)
        })
    }
}

/// `resolved`, when `host` may be reached at them: some address, and none
/// internal unless the operator lists `host`.
///
/// # Errors
/// No address, or an internal one for a host not listed.
fn checked(
    host: &str,
    resolved: Vec<SocketAddr>,
    listed: &[String],
) -> Result<Vec<SocketAddr>, String> {
    if resolved.is_empty() {
        return Err(format!("{host} resolved to no address"));
    }
    let normalized = host.trim_end_matches('.');
    if listed
        .iter()
        .any(|entry| entry.trim_end_matches('.').eq_ignore_ascii_case(normalized))
    {
        return Ok(resolved);
    }
    match resolved
        .iter()
        .find(|address| norn_api::net::internal_ip(address.ip()))
    {
        Some(internal) => Err(format!(
            "{host} resolved to internal address {}",
            internal.ip()
        )),
        None => Ok(resolved),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{Read as _, Write as _};
    fn at(ip: &str) -> SocketAddr {
        SocketAddr::new(ip.parse().unwrap(), 0)
    }
    #[tokio::test]
    async fn egress_refuses_internal_ips_and_pins_checked_addresses() {
        let (listed, api) = (vec!["metrics.internal.example".into()], "api.example.com");
        for ip in ["127.0.0.1", "10.0.0.7", "169.254.169.254", "::1", "fd00::1"] {
            let res = vec![at("93.184.216.34"), at(ip)];
            assert!(checked(api, res.clone(), &listed).is_err(), "{ip}");
            for host in ["metrics.internal.example", "METRICS.INTERNAL.EXAMPLE."] {
                assert_eq!(checked(host, res.clone(), &listed), Ok(res.clone()));
            }
        }
        let p = vec![at("93.184.216.34"), at("2606:2800:220:1::1")];
        assert!(checked(api, p.clone(), &[]) == Ok(p) && checked(api, vec![], &listed).is_err());
        let ok_cfg = r#"{"NORN_SOURCE_ALLOWED_HOSTS":"a.example, b"}"#;
        let bad_cfg = r#"{"NORN_SOURCE_ALLOWED_HOSTS":"https://a.example:8443/x"}"#;
        assert!(Outbound::new("{}").is_ok() && Outbound::new(ok_cfg).is_ok());
        assert!(Outbound::new(bad_cfg).is_err());
        let ln = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://localhost:{}/", ln.local_addr().unwrap().port());
        let srv = std::thread::spawn(move || {
            let (mut s, _) = ln.accept().unwrap();
            let _read = s.read(&mut [0_u8; 1024]).unwrap();
            let rsp = b"HTTP/1.1 204 No Content\r\nconnection: close\r\n\r\n";
            s.write_all(rsp).unwrap();
        });
        let c0 = pinned_client(vec![]).unwrap();
        assert!(c0.get(&url).send().await.is_err());
        let c1 = pinned_client(vec!["localhost".into()]).unwrap();
        assert_eq!(c1.get(&url).send().await.unwrap().status().as_u16(), 204);
        srv.join().unwrap();
    }
}
