use std::io::Read as _;

use crate::companion::push::{
    PushRefusal, PushSubscriptionStore, WakeupDispatch, assert_zero_payload_wire_frame,
    validate_push_endpoint,
};
use crate::net::{FixedPinnedResolver, PinnedHttpsResolver};

const MAX_RELAY_RESPONSE_BYTES: u64 = 4096;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RelayRefusal {
    Push(PushRefusal),
    DnsPinFailed,
    RedirectRefused,
    DeliveryFailed,
    Expired,
}

impl From<PushRefusal> for RelayRefusal {
    fn from(value: PushRefusal) -> Self {
        Self::Push(value)
    }
}

pub fn deliver_wakeup(
    store: &PushSubscriptionStore,
    dispatch: &WakeupDispatch,
    now_ms: u64,
) -> Result<u16, RelayRefusal> {
    store.verify_dispatch_fresh(dispatch)?;
    let frame = assert_zero_payload_wire_frame(dispatch.frame_json())?;
    if now_ms < frame.issued_at_ms() {
        return Err(RelayRefusal::Push(PushRefusal::WakeupNotYetValid));
    }
    if now_ms >= frame.expires_at_ms() {
        return Err(RelayRefusal::Expired);
    }
    let canonical = frame.to_zero_payload_json().map_err(RelayRefusal::Push)?;
    if canonical.as_bytes() != dispatch.frame_json().as_bytes() {
        return Err(RelayRefusal::Push(PushRefusal::WakeFrameAuditFailed));
    }
    let parsed = validate_push_endpoint(dispatch.endpoint(), store.policy())?;
    if parsed.scheme() != "https" {
        return Err(RelayRefusal::DnsPinFailed);
    }
    let host = parsed.host_str().ok_or(RelayRefusal::DnsPinFailed)?;
    let port = parsed.port().unwrap_or(443);
    let pinned = PinnedHttpsResolver::resolve_public_https(host, port)
        .map_err(|_err| RelayRefusal::DnsPinFailed)?;
    post_pinned(dispatch.endpoint(), canonical.as_bytes(), pinned)
}

fn post_pinned(
    endpoint: &str,
    body: &[u8],
    pinned: Vec<std::net::SocketAddr>,
) -> Result<u16, RelayRefusal> {
    crate::http_server::install_post_quantum_tls_provider();
    let config = ureq::Agent::config_builder()
        .tls_config(crate::http_server::post_quantum_tls_config())
        .timeout_global(Some(std::time::Duration::from_secs(10)))
        .max_redirects(0)
        .http_status_as_error(false)
        .https_only(true)
        .proxy(None)
        .build();
    let agent = ureq::Agent::with_parts(
        config,
        ureq::unversioned::transport::DefaultConnector::default(),
        FixedPinnedResolver::new(pinned),
    );
    let request = ureq::http::Request::builder()
        .method("POST")
        .uri(endpoint)
        .header("content-type", "application/json")
        .body(body)
        .map_err(|_err| RelayRefusal::DeliveryFailed)?;
    let mut response = agent
        .run(request)
        .map_err(|_err| RelayRefusal::DeliveryFailed)?;
    let status = response.status().as_u16();
    if (300..400).contains(&status) {
        return Err(RelayRefusal::RedirectRefused);
    }
    let mut limited = response
        .body_mut()
        .as_reader()
        .take(MAX_RELAY_RESPONSE_BYTES);
    let mut sink = Vec::new();
    limited
        .read_to_end(&mut sink)
        .map_err(|_err| RelayRefusal::DeliveryFailed)?;
    Ok(status)
}
