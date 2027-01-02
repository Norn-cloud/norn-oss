use std::collections::{BTreeMap, BTreeSet};

use base64::{Engine as _, engine::general_purpose::URL_SAFE_NO_PAD};
use http::StatusCode;
use p256::PublicKey as P256PublicKey;
use serde::{Deserialize, Deserializer, Serialize};

use crate::companion::is_valid_actor_id;
use crate::refusal::{Refusal, RefusalCategory};

pub const WAKE_SCHEMA_VERSION: &str = "norn.wake/1";
pub const MAX_WAKE_TTL_MS: u64 = 86_400_000;
pub const MAX_WAKE_FRAME_BYTES: usize = 256;

const MAX_OPAQUE_TOKEN_LEN: usize = 64;
const MAX_DEVICE_ID_LEN: usize = 128;
#[cfg(not(target_arch = "wasm32"))]
pub(crate) const MAX_PASSKEYS_PER_ACTOR: usize = 16;
pub(crate) const MAX_SUBSCRIPTIONS_PER_ACTOR: usize = 16;
pub(crate) const MAX_DEVICE_GENERATIONS_PER_ACTOR: usize = 32;
const MAX_TOTAL_SUBSCRIPTIONS: usize = 2048;
const MAX_TOTAL_DEVICE_GENERATIONS: usize = 4096;
const MAX_PUSH_ACTORS: usize = 2048;
#[cfg(not(target_arch = "wasm32"))]
const MAX_ALLOWLISTED_HOSTS: usize = 64;
const MAX_ENDPOINT_LEN: usize = 2048;
const P256_UNCOMPRESSED_LEN: usize = 65;
const PUSH_AUTH_SECRET_LEN: usize = 16;
const ALLOWED_WAKE_KEYS: [&str; 6] = [
    "cell_id",
    "event_kind",
    "expires_at_ms",
    "issued_at_ms",
    "schema_version",
    "wake_id",
];
const FORBIDDEN_INTERNAL_SUFFIXES: [&str; 4] = [".internal", ".local", ".localhost", ".arpa"];

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WakeEventKind {
    ApprovalRequested,
    AlertRaised,
    BriefingReady,
}

impl WakeEventKind {
    #[must_use]
    pub const fn as_wire_str(self) -> &'static str {
        match self {
            Self::ApprovalRequested => "approval_requested",
            Self::AlertRaised => "alert_raised",
            Self::BriefingReady => "briefing_ready",
        }
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RawZeroPayloadWakeup {
    schema_version: String,
    cell_id: String,
    wake_id: String,
    event_kind: WakeEventKind,
    issued_at_ms: u64,
    expires_at_ms: u64,
}

#[doc = r#"```compile_fail,E0451
use norn_api::companion::{WakeEventKind, ZeroPayloadWakeup};

let _forged = ZeroPayloadWakeup {
    schema_version: "norn.wake/1".to_owned(),
    cell_id: "cell_1".to_owned(),
    wake_id: "wake_1".to_owned(),
    event_kind: WakeEventKind::ApprovalRequested,
    issued_at_ms: 1,
    expires_at_ms: 2,
};
```"#]
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ZeroPayloadWakeup {
    schema_version: String,
    cell_id: String,
    wake_id: String,
    event_kind: WakeEventKind,
    issued_at_ms: u64,
    expires_at_ms: u64,
}

impl<'de> Deserialize<'de> for ZeroPayloadWakeup {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: Deserializer<'de>,
    {
        let raw = RawZeroPayloadWakeup::deserialize(deserializer)?;
        if raw.schema_version != WAKE_SCHEMA_VERSION {
            return Err(serde::de::Error::custom(
                "unsupported zero-payload wakeup schema_version",
            ));
        }
        Self::new(
            raw.cell_id,
            raw.wake_id,
            raw.event_kind,
            raw.issued_at_ms,
            raw.expires_at_ms,
        )
        .map_err(|err| serde::de::Error::custom(err.code()))
    }
}

impl ZeroPayloadWakeup {
    pub fn new(
        cell_id: impl Into<String>,
        wake_id: impl Into<String>,
        event_kind: WakeEventKind,
        issued_at_ms: u64,
        expires_at_ms: u64,
    ) -> Result<Self, PushRefusal> {
        let cell_id = cell_id.into();
        let wake_id = wake_id.into();
        if !is_opaque_token(&cell_id) {
            return Err(PushRefusal::InvalidCellId);
        }
        if !is_opaque_token(&wake_id) {
            return Err(PushRefusal::InvalidWakeId);
        }
        if expires_at_ms <= issued_at_ms {
            return Err(PushRefusal::InvalidWakeWindow);
        }
        if expires_at_ms.saturating_sub(issued_at_ms) > MAX_WAKE_TTL_MS {
            return Err(PushRefusal::InvalidWakeWindow);
        }
        Ok(Self {
            schema_version: WAKE_SCHEMA_VERSION.to_owned(),
            cell_id,
            wake_id,
            event_kind,
            issued_at_ms,
            expires_at_ms,
        })
    }

    #[must_use]
    pub fn schema_version(&self) -> &str {
        &self.schema_version
    }

    #[must_use]
    pub fn cell_id(&self) -> &str {
        &self.cell_id
    }

    #[must_use]
    pub fn wake_id(&self) -> &str {
        &self.wake_id
    }

    #[must_use]
    pub const fn event_kind(&self) -> WakeEventKind {
        self.event_kind
    }

    #[must_use]
    pub const fn issued_at_ms(&self) -> u64 {
        self.issued_at_ms
    }

    #[must_use]
    pub const fn expires_at_ms(&self) -> u64 {
        self.expires_at_ms
    }

    pub fn to_zero_payload_json(&self) -> Result<String, PushRefusal> {
        let bytes = norn_ir::canonical::canonical_json_exact_of(self)
            .map_err(|_err| PushRefusal::WakeFrameAuditFailed)?;
        let serialized =
            String::from_utf8(bytes).map_err(|_err| PushRefusal::WakeFrameAuditFailed)?;
        let _verified = assert_zero_payload_wire_frame(&serialized)?;
        Ok(serialized)
    }
}

pub fn assert_zero_payload_wire_frame(json_frame: &str) -> Result<ZeroPayloadWakeup, PushRefusal> {
    if json_frame.is_empty() || json_frame.len() > MAX_WAKE_FRAME_BYTES {
        return Err(PushRefusal::WakeFrameSizeExceeded);
    }
    let parsed_value: serde_json::Value =
        serde_json::from_str(json_frame).map_err(|_err| PushRefusal::WakeFrameAuditFailed)?;
    let Some(map) = parsed_value.as_object() else {
        return Err(PushRefusal::WakeFrameAuditFailed);
    };
    let actual_keys: BTreeSet<&str> = map.keys().map(String::as_str).collect();
    let expected_keys: BTreeSet<&str> = ALLOWED_WAKE_KEYS.into_iter().collect();
    if actual_keys != expected_keys {
        return Err(PushRefusal::WakeFrameExtraOrMissingFields);
    }
    let wakeup: ZeroPayloadWakeup =
        serde_json::from_str(json_frame).map_err(|_err| PushRefusal::WakeFrameAuditFailed)?;
    if map
        .get("schema_version")
        .and_then(serde_json::Value::as_str)
        != Some(WAKE_SCHEMA_VERSION)
    {
        return Err(PushRefusal::WakeFrameAuditFailed);
    }
    if map.get("event_kind").and_then(serde_json::Value::as_str)
        != Some(wakeup.event_kind.as_wire_str())
    {
        return Err(PushRefusal::WakeFrameAuditFailed);
    }
    let canonical_bytes = norn_ir::canonical::canonical_json_exact_of(&wakeup)
        .map_err(|_err| PushRefusal::WakeFrameAuditFailed)?;
    if json_frame.as_bytes() != canonical_bytes.as_slice() {
        return Err(PushRefusal::WakeFrameAuditFailed);
    }
    Ok(wakeup)
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PushSubscriptionKeys {
    pub p256dh: String,
    pub auth: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PushSubscriptionRegistration {
    pub device_id: String,
    pub endpoint: String,
    pub keys: PushSubscriptionKeys,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PushRelayPolicy {
    Disabled,
    AllowPublicHttps,
    AllowlistedHosts(BTreeSet<String>),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ActorPushStatus {
    Active { epoch: u64 },
    Suspended { epoch: u64 },
}

impl ActorPushStatus {
    #[must_use]
    pub const fn epoch(self) -> u64 {
        match self {
            Self::Active { epoch } | Self::Suspended { epoch } => epoch,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PushSubscriptionRecord {
    actor_id: String,
    device_id: String,
    endpoint: String,
    p256dh_sec1: [u8; P256_UNCOMPRESSED_LEN],
    auth_secret: [u8; PUSH_AUTH_SECRET_LEN],
    revocation_epoch: u64,
    device_generation: u64,
    registered_at_ms: u64,
}

#[cfg(not(target_arch = "wasm32"))]
pub(crate) struct PushRecordRestore {
    pub(crate) actor_id: String,
    pub(crate) device_id: String,
    pub(crate) endpoint: String,
    pub(crate) p256dh_sec1: [u8; P256_UNCOMPRESSED_LEN],
    pub(crate) auth_secret: [u8; PUSH_AUTH_SECRET_LEN],
    pub(crate) revocation_epoch: u64,
    pub(crate) device_generation: u64,
    pub(crate) registered_at_ms: u64,
}

#[cfg(not(target_arch = "wasm32"))]
pub(crate) type PushStoreSnapshot = (
    Vec<(String, ActorPushStatus)>,
    Vec<(String, String, u64)>,
    Vec<PushSubscriptionRecord>,
);

impl PushSubscriptionRecord {
    #[cfg(not(target_arch = "wasm32"))]
    pub(crate) fn restore(parts: PushRecordRestore) -> Result<Self, PushRefusal> {
        if !is_valid_actor_id(&parts.actor_id) {
            return Err(PushRefusal::InvalidActorId);
        }
        if !is_valid_device_id(&parts.device_id)
            || parts.revocation_epoch == 0
            || parts.device_generation == 0
        {
            return Err(PushRefusal::InvalidDeviceId);
        }
        let _endpoint =
            validate_push_endpoint(&parts.endpoint, &PushRelayPolicy::AllowPublicHttps)?;
        if parts.p256dh_sec1.first() != Some(&0x04)
            || P256PublicKey::from_sec1_bytes(&parts.p256dh_sec1).is_err()
        {
            return Err(PushRefusal::InvalidP256dhKey);
        }
        if parts.auth_secret == [0_u8; PUSH_AUTH_SECRET_LEN] {
            return Err(PushRefusal::InvalidAuthSecret);
        }
        Ok(Self {
            actor_id: parts.actor_id,
            device_id: parts.device_id,
            endpoint: parts.endpoint,
            p256dh_sec1: parts.p256dh_sec1,
            auth_secret: parts.auth_secret,
            revocation_epoch: parts.revocation_epoch,
            device_generation: parts.device_generation,
            registered_at_ms: parts.registered_at_ms,
        })
    }

    #[must_use]
    pub fn actor_id(&self) -> &str {
        &self.actor_id
    }

    #[must_use]
    pub fn device_id(&self) -> &str {
        &self.device_id
    }

    #[must_use]
    pub fn endpoint(&self) -> &str {
        &self.endpoint
    }

    #[must_use]
    pub const fn p256dh_sec1(&self) -> &[u8; P256_UNCOMPRESSED_LEN] {
        &self.p256dh_sec1
    }

    #[must_use]
    pub const fn auth_secret(&self) -> &[u8; PUSH_AUTH_SECRET_LEN] {
        &self.auth_secret
    }

    #[must_use]
    pub const fn revocation_epoch(&self) -> u64 {
        self.revocation_epoch
    }

    #[must_use]
    pub const fn device_generation(&self) -> u64 {
        self.device_generation
    }

    #[must_use]
    pub const fn registered_at_ms(&self) -> u64 {
        self.registered_at_ms
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WakeupDispatch {
    actor_id: String,
    device_id: String,
    endpoint: String,
    revocation_epoch: u64,
    device_generation: u64,
    frame_json: String,
}

impl WakeupDispatch {
    #[must_use]
    pub fn actor_id(&self) -> &str {
        &self.actor_id
    }

    #[must_use]
    pub fn device_id(&self) -> &str {
        &self.device_id
    }

    #[must_use]
    pub fn endpoint(&self) -> &str {
        &self.endpoint
    }

    #[must_use]
    pub const fn revocation_epoch(&self) -> u64 {
        self.revocation_epoch
    }

    #[must_use]
    pub const fn device_generation(&self) -> u64 {
        self.device_generation
    }

    #[must_use]
    pub fn frame_json(&self) -> &str {
        &self.frame_json
    }

    #[cfg(test)]
    pub(crate) fn with_frame_json_for_test(mut self, frame_json: String) -> Self {
        self.frame_json = frame_json;
        self
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PushRefusal {
    PushDisabled,
    InvalidActorId,
    InvalidDeviceId,
    InvalidEndpointUrl,
    InsecureEndpointScheme,
    EndpointCredentialsForbidden,
    EndpointFragmentForbidden,
    EndpointPortForbidden,
    EndpointSsrfBlocked,
    EndpointHostNotAllowlisted,
    InvalidP256dhKey,
    InvalidAuthSecret,
    ActorSuspended,
    DeviceRevoked,
    NoActiveSubscriptions,
    SubscriptionStoreFull,
    InvalidCellId,
    InvalidWakeId,
    InvalidWakeWindow,
    WakeupExpired,
    WakeupNotYetValid,
    WakeFrameSizeExceeded,
    WakeFrameExtraOrMissingFields,
    WakeFrameAuditFailed,
}

impl PushRefusal {
    #[must_use]
    pub const fn code(&self) -> &'static str {
        match self {
            Self::PushDisabled => "companion.push.disabled",
            Self::InvalidActorId => "companion.push.invalid_actor_id",
            Self::InvalidDeviceId => "companion.push.invalid_device_id",
            Self::InvalidEndpointUrl => "companion.push.invalid_endpoint_url",
            Self::InsecureEndpointScheme => "companion.push.insecure_endpoint_scheme",
            Self::EndpointCredentialsForbidden => "companion.push.endpoint_credentials_forbidden",
            Self::EndpointFragmentForbidden => "companion.push.endpoint_fragment_forbidden",
            Self::EndpointPortForbidden => "companion.push.endpoint_port_forbidden",
            Self::EndpointSsrfBlocked => "companion.push.endpoint_ssrf_blocked",
            Self::EndpointHostNotAllowlisted => "companion.push.endpoint_host_not_allowlisted",
            Self::InvalidP256dhKey => "companion.push.invalid_p256dh_key",
            Self::InvalidAuthSecret => "companion.push.invalid_auth_secret",
            Self::ActorSuspended => "companion.push.actor_suspended",
            Self::DeviceRevoked => "companion.push.device_revoked",
            Self::NoActiveSubscriptions => "companion.push.no_active_subscriptions",
            Self::SubscriptionStoreFull => "companion.push.subscription_store_full",
            Self::InvalidCellId => "companion.push.invalid_cell_id",
            Self::InvalidWakeId => "companion.push.invalid_wake_id",
            Self::InvalidWakeWindow => "companion.push.invalid_wake_window",
            Self::WakeupExpired => "companion.push.wakeup_expired",
            Self::WakeupNotYetValid => "companion.push.wakeup_not_yet_valid",
            Self::WakeFrameSizeExceeded => "companion.push.wake_frame_size_exceeded",
            Self::WakeFrameExtraOrMissingFields => {
                "companion.push.wake_frame_extra_or_missing_fields"
            }
            Self::WakeFrameAuditFailed => "companion.push.wake_frame_audit_failed",
        }
    }
}

impl From<PushRefusal> for Refusal {
    fn from(value: PushRefusal) -> Self {
        let code = value.code();
        match value {
            PushRefusal::PushDisabled
            | PushRefusal::ActorSuspended
            | PushRefusal::DeviceRevoked
            | PushRefusal::EndpointSsrfBlocked
            | PushRefusal::EndpointHostNotAllowlisted => Self::new(
                StatusCode::FORBIDDEN,
                code,
                "push wakeup operation refused",
                "push relay policy, actor status, or endpoint security policy forbids this operation",
            )
            .with_category(RefusalCategory::Permission),
            PushRefusal::SubscriptionStoreFull => Self::new(
                StatusCode::TOO_MANY_REQUESTS,
                code,
                "push subscription capacity reached",
                "revoke an existing device before registering another",
            )
            .with_category(RefusalCategory::Limit),
            PushRefusal::NoActiveSubscriptions
            | PushRefusal::WakeupExpired
            | PushRefusal::WakeupNotYetValid => Self::new(
                StatusCode::PRECONDITION_FAILED,
                code,
                "push wakeup precondition not met",
                "actor has no active push subscription or the wakeup frame is outside its validity window",
            )
            .with_category(RefusalCategory::Precondition),
            PushRefusal::InvalidActorId
            | PushRefusal::InvalidDeviceId
            | PushRefusal::InvalidEndpointUrl
            | PushRefusal::InsecureEndpointScheme
            | PushRefusal::EndpointCredentialsForbidden
            | PushRefusal::EndpointFragmentForbidden
            | PushRefusal::EndpointPortForbidden
            | PushRefusal::InvalidP256dhKey
            | PushRefusal::InvalidAuthSecret
            | PushRefusal::InvalidCellId
            | PushRefusal::InvalidWakeId
            | PushRefusal::InvalidWakeWindow
            | PushRefusal::WakeFrameSizeExceeded
            | PushRefusal::WakeFrameExtraOrMissingFields
            | PushRefusal::WakeFrameAuditFailed => Self::new(
                StatusCode::BAD_REQUEST,
                code,
                "invalid push subscription or wakeup frame",
                "supply a valid HTTPS Web Push subscription and zero-payload wakeup frame",
            )
            .with_category(RefusalCategory::Invalid),
        }
    }
}

#[cfg(not(target_arch = "wasm32"))]
pub(crate) fn is_valid_push_relay_policy(policy: &PushRelayPolicy) -> bool {
    match policy {
        PushRelayPolicy::Disabled | PushRelayPolicy::AllowPublicHttps => true,
        PushRelayPolicy::AllowlistedHosts(hosts) => {
            !hosts.is_empty()
                && hosts.len() <= MAX_ALLOWLISTED_HOSTS
                && hosts.iter().all(|host| {
                    !host.is_empty()
                        && host.len() <= 253
                        && host.trim() == host
                        && host.is_ascii()
                        && !host.ends_with('.')
                        && host == &host.to_ascii_lowercase()
                        && !host
                            .bytes()
                            .any(|b| matches!(b, b'/' | b':' | b'@' | b'?' | b'#'))
                        && validate_push_endpoint(
                            &format!("https://{host}/"),
                            &PushRelayPolicy::AllowPublicHttps,
                        )
                        .is_ok_and(|parsed| {
                            matches!(parsed.host(), Some(url::Host::Domain(domain)) if domain == host.as_str())
                        })
                })
        }
    }
}

pub fn validate_push_endpoint(
    endpoint: &str,
    policy: &PushRelayPolicy,
) -> Result<url::Url, PushRefusal> {
    if matches!(policy, PushRelayPolicy::Disabled) {
        return Err(PushRefusal::PushDisabled);
    }
    if endpoint.is_empty() || endpoint.len() > MAX_ENDPOINT_LEN {
        return Err(PushRefusal::InvalidEndpointUrl);
    }
    let parsed = url::Url::parse(endpoint).map_err(|_err| PushRefusal::InvalidEndpointUrl)?;
    if parsed.scheme() != "https" {
        return Err(PushRefusal::InsecureEndpointScheme);
    }
    if !parsed.username().is_empty() || parsed.password().is_some() {
        return Err(PushRefusal::EndpointCredentialsForbidden);
    }
    if parsed.fragment().is_some() {
        return Err(PushRefusal::EndpointFragmentForbidden);
    }
    if parsed.port().is_some_and(|port| port != 443) {
        return Err(PushRefusal::EndpointPortForbidden);
    }
    let Some(host) = parsed.host() else {
        return Err(PushRefusal::InvalidEndpointUrl);
    };
    if crate::net::internal_host(&host) {
        return Err(PushRefusal::EndpointSsrfBlocked);
    }
    match host {
        url::Host::Ipv4(ip) => {
            if ip.is_loopback()
                || ip.is_private()
                || ip.is_link_local()
                || ip.is_unspecified()
                || ip.is_broadcast()
                || ip.is_documentation()
            {
                return Err(PushRefusal::EndpointSsrfBlocked);
            }
            if matches!(policy, PushRelayPolicy::AllowlistedHosts(_)) {
                return Err(PushRefusal::EndpointHostNotAllowlisted);
            }
        }
        url::Host::Ipv6(ip) => {
            if ip.is_loopback() || ip.is_unspecified() || crate::net::internal_ipv6(ip) {
                return Err(PushRefusal::EndpointSsrfBlocked);
            }
            if matches!(policy, PushRelayPolicy::AllowlistedHosts(_)) {
                return Err(PushRefusal::EndpointHostNotAllowlisted);
            }
        }
        url::Host::Domain(domain) => {
            let trimmed = domain.trim_end_matches('.');
            let lower = trimmed.to_ascii_lowercase();
            if FORBIDDEN_INTERNAL_SUFFIXES
                .iter()
                .any(|suffix| lower.ends_with(suffix))
            {
                return Err(PushRefusal::EndpointSsrfBlocked);
            }
            match policy {
                PushRelayPolicy::Disabled => return Err(PushRefusal::PushDisabled),
                PushRelayPolicy::AllowPublicHttps => {}
                PushRelayPolicy::AllowlistedHosts(allowed) => {
                    if !allowed
                        .iter()
                        .any(|entry| entry.eq_ignore_ascii_case(&lower))
                    {
                        return Err(PushRefusal::EndpointHostNotAllowlisted);
                    }
                }
            }
        }
    }
    Ok(parsed)
}

#[derive(Debug, Clone)]
pub struct PushSubscriptionStore {
    policy: PushRelayPolicy,
    actors: BTreeMap<String, ActorPushStatus>,
    device_generations: BTreeMap<(String, String), u64>,
    subscriptions: BTreeMap<(String, String), PushSubscriptionRecord>,
}

impl Default for PushSubscriptionStore {
    fn default() -> Self {
        Self::new(PushRelayPolicy::Disabled)
    }
}

impl PushSubscriptionStore {
    #[must_use]
    pub const fn new(policy: PushRelayPolicy) -> Self {
        Self {
            policy,
            actors: BTreeMap::new(),
            device_generations: BTreeMap::new(),
            subscriptions: BTreeMap::new(),
        }
    }

    #[must_use]
    pub const fn policy(&self) -> &PushRelayPolicy {
        &self.policy
    }

    pub fn set_policy(&mut self, policy: PushRelayPolicy) {
        self.policy = policy;
    }

    #[cfg(not(target_arch = "wasm32"))]
    pub(crate) fn snapshot(&self) -> PushStoreSnapshot {
        let actors = self
            .actors
            .iter()
            .map(|(actor_id, status)| (actor_id.clone(), *status))
            .collect();
        let generations = self
            .device_generations
            .iter()
            .map(|((actor_id, device_id), generation)| {
                (actor_id.clone(), device_id.clone(), *generation)
            })
            .collect();
        let subscriptions = self.subscriptions.values().cloned().collect();
        (actors, generations, subscriptions)
    }

    #[cfg(not(target_arch = "wasm32"))]
    pub(crate) fn restore(
        policy: PushRelayPolicy,
        actors: Vec<(String, ActorPushStatus)>,
        generations: Vec<(String, String, u64)>,
        subscriptions: Vec<PushSubscriptionRecord>,
    ) -> Result<Self, PushRefusal> {
        if !is_valid_push_relay_policy(&policy) {
            return Err(PushRefusal::EndpointHostNotAllowlisted);
        }
        if actors.len() > MAX_PUSH_ACTORS
            || generations.len() > MAX_TOTAL_DEVICE_GENERATIONS
            || subscriptions.len() > MAX_TOTAL_SUBSCRIPTIONS
        {
            return Err(PushRefusal::SubscriptionStoreFull);
        }
        let mut store = Self::new(policy);
        for (actor_id, status) in actors {
            if !is_valid_actor_id(&actor_id) || status.epoch() == 0 {
                return Err(PushRefusal::InvalidActorId);
            }
            if store.actors.insert(actor_id, status).is_some() {
                return Err(PushRefusal::InvalidActorId);
            }
        }
        let mut per_actor_generations: BTreeMap<String, usize> = BTreeMap::new();
        for (actor_id, device_id, generation) in generations {
            if !is_valid_actor_id(&actor_id) || !is_valid_device_id(&device_id) || generation == 0 {
                return Err(PushRefusal::InvalidDeviceId);
            }
            let count = per_actor_generations.entry(actor_id.clone()).or_insert(0);
            *count = count.saturating_add(1);
            if *count > MAX_DEVICE_GENERATIONS_PER_ACTOR {
                return Err(PushRefusal::SubscriptionStoreFull);
            }
            if store
                .device_generations
                .insert((actor_id, device_id), generation)
                .is_some()
            {
                return Err(PushRefusal::InvalidDeviceId);
            }
        }
        let mut per_actor_subs: BTreeMap<String, usize> = BTreeMap::new();
        for record in subscriptions {
            let Some(actor_status) = store.actors.get(&record.actor_id) else {
                return Err(PushRefusal::InvalidActorId);
            };
            if actor_status.epoch() < record.revocation_epoch {
                return Err(PushRefusal::DeviceRevoked);
            }
            let key = (record.actor_id.clone(), record.device_id.clone());
            if store
                .device_generations
                .get(&key)
                .is_none_or(|generation| *generation < record.device_generation)
            {
                return Err(PushRefusal::DeviceRevoked);
            }
            let count = per_actor_subs.entry(record.actor_id.clone()).or_insert(0);
            *count = count.saturating_add(1);
            if *count > MAX_SUBSCRIPTIONS_PER_ACTOR {
                return Err(PushRefusal::SubscriptionStoreFull);
            }
            if store.subscriptions.insert(key, record).is_some() {
                return Err(PushRefusal::InvalidDeviceId);
            }
        }
        Ok(store)
    }

    #[must_use]
    pub fn actor_status(&self, actor_id: &str) -> ActorPushStatus {
        self.actors
            .get(actor_id)
            .copied()
            .unwrap_or(ActorPushStatus::Active { epoch: 1 })
    }

    pub fn register(
        &mut self,
        authenticated_actor_id: &str,
        registration: &PushSubscriptionRegistration,
        now_ms: u64,
    ) -> Result<PushSubscriptionRecord, PushRefusal> {
        if !is_valid_actor_id(authenticated_actor_id) {
            return Err(PushRefusal::InvalidActorId);
        }
        if !is_valid_device_id(&registration.device_id) {
            return Err(PushRefusal::InvalidDeviceId);
        }
        if !self.actors.contains_key(authenticated_actor_id) && self.actors.len() >= MAX_PUSH_ACTORS
        {
            return Err(PushRefusal::SubscriptionStoreFull);
        }
        let status = self.actor_status(authenticated_actor_id);
        if matches!(status, ActorPushStatus::Suspended { .. }) {
            return Err(PushRefusal::ActorSuspended);
        }
        let validated_url = validate_push_endpoint(&registration.endpoint, &self.policy)?;
        let p256dh_sec1 = decode_and_verify_p256dh(&registration.keys.p256dh)?;
        let auth_secret = decode_and_verify_auth(&registration.keys.auth)?;

        let key = (
            authenticated_actor_id.to_owned(),
            registration.device_id.clone(),
        );
        if !self.subscriptions.contains_key(&key)
            && (self.subscription_count(authenticated_actor_id) >= MAX_SUBSCRIPTIONS_PER_ACTOR
                || self.subscriptions.len() >= MAX_TOTAL_SUBSCRIPTIONS)
        {
            return Err(PushRefusal::SubscriptionStoreFull);
        }
        let _prev_status = self
            .actors
            .insert(authenticated_actor_id.to_owned(), status);
        if !self.device_generations.contains_key(&key) {
            if self.device_generation_count(authenticated_actor_id)
                >= MAX_DEVICE_GENERATIONS_PER_ACTOR
            {
                self.compact_actor_generations(authenticated_actor_id);
            }
            if self.device_generations.len() >= MAX_TOTAL_DEVICE_GENERATIONS {
                self.compact_global_generations();
            }
            if self.device_generation_count(authenticated_actor_id)
                >= MAX_DEVICE_GENERATIONS_PER_ACTOR
                || self.device_generations.len() >= MAX_TOTAL_DEVICE_GENERATIONS
            {
                return Err(PushRefusal::SubscriptionStoreFull);
            }
        }
        let epoch = self.actor_status(authenticated_actor_id).epoch();
        let next_gen = self
            .device_generations
            .get(&key)
            .copied()
            .unwrap_or(0)
            .saturating_add(1);
        let _prev_gen = self.device_generations.insert(key.clone(), next_gen);
        let record = PushSubscriptionRecord {
            actor_id: authenticated_actor_id.to_owned(),
            device_id: registration.device_id.clone(),
            endpoint: validated_url.to_string(),
            p256dh_sec1,
            auth_secret,
            revocation_epoch: epoch,
            device_generation: next_gen,
            registered_at_ms: now_ms,
        };
        let _replaced = self.subscriptions.insert(key, record.clone());
        Ok(record)
    }

    pub fn revoke_device(&mut self, actor_id: &str, device_id: &str) -> bool {
        let key = (actor_id.to_owned(), device_id.to_owned());
        if self.subscriptions.remove(&key).is_none() {
            return false;
        }
        let next_gen = self
            .device_generations
            .get(&key)
            .copied()
            .unwrap_or(0)
            .saturating_add(1);
        let _prev_gen = self.device_generations.insert(key, next_gen);
        if self.device_generation_count(actor_id) >= MAX_DEVICE_GENERATIONS_PER_ACTOR {
            self.compact_actor_generations(actor_id);
        }
        true
    }

    #[must_use]
    pub(crate) fn subscription_count(&self, actor_id: &str) -> usize {
        self.subscriptions
            .keys()
            .filter(|(owner, _device)| owner == actor_id)
            .count()
    }

    #[must_use]
    fn device_generation_count(&self, actor_id: &str) -> usize {
        self.device_generations
            .keys()
            .filter(|(owner, _device)| owner == actor_id)
            .count()
    }

    fn compact_actor_generations(&mut self, actor_id: &str) {
        let next_epoch = self.actor_status(actor_id).epoch().saturating_add(1);
        let next_status = match self.actor_status(actor_id) {
            ActorPushStatus::Active { .. } => ActorPushStatus::Active { epoch: next_epoch },
            ActorPushStatus::Suspended { .. } => ActorPushStatus::Suspended { epoch: next_epoch },
        };
        let _prev = self.actors.insert(actor_id.to_owned(), next_status);
        for ((owner, _device), record) in &mut self.subscriptions {
            if owner == actor_id {
                record.revocation_epoch = next_epoch;
            }
        }
        self.device_generations
            .retain(|key, _gen| key.0 != actor_id || self.subscriptions.contains_key(key));
    }

    fn compact_global_generations(&mut self) {
        let stale_actors: BTreeSet<String> = self
            .device_generations
            .keys()
            .filter(|key| !self.subscriptions.contains_key(*key))
            .map(|(owner, _device)| owner.clone())
            .collect();
        for actor_id in stale_actors {
            self.compact_actor_generations(&actor_id);
        }
    }

    pub fn suspend_actor(&mut self, actor_id: &str) -> u64 {
        let next_epoch = self.actor_status(actor_id).epoch().saturating_add(1);
        let _prev = self.actors.insert(
            actor_id.to_owned(),
            ActorPushStatus::Suspended { epoch: next_epoch },
        );
        self.subscriptions
            .retain(|(owner, _device), _record| owner != actor_id);
        self.device_generations
            .retain(|(owner, _device), _gen| owner != actor_id);
        next_epoch
    }

    pub fn reactivate_actor(&mut self, actor_id: &str) -> u64 {
        let next_epoch = self.actor_status(actor_id).epoch().saturating_add(1);
        let _prev = self.actors.insert(
            actor_id.to_owned(),
            ActorPushStatus::Active { epoch: next_epoch },
        );
        self.subscriptions
            .retain(|(owner, _device), _record| owner != actor_id);
        self.device_generations
            .retain(|(owner, _device), _gen| owner != actor_id);
        next_epoch
    }

    #[must_use]
    pub fn deliverable_subscriptions(&self, actor_id: &str) -> Vec<&PushSubscriptionRecord> {
        if matches!(self.policy, PushRelayPolicy::Disabled) {
            return Vec::new();
        }
        let ActorPushStatus::Active { epoch } = self.actor_status(actor_id) else {
            return Vec::new();
        };
        self.subscriptions
            .values()
            .filter(|record| {
                record.actor_id == actor_id
                    && record.revocation_epoch == epoch
                    && validate_push_endpoint(&record.endpoint, &self.policy).is_ok()
            })
            .collect()
    }

    pub fn prepare_wakeup_dispatch(
        &self,
        actor_id: &str,
        wakeup: &ZeroPayloadWakeup,
        now_ms: u64,
    ) -> Result<Vec<WakeupDispatch>, PushRefusal> {
        if matches!(self.policy, PushRelayPolicy::Disabled) {
            return Err(PushRefusal::PushDisabled);
        }
        let ActorPushStatus::Active { epoch } = self.actor_status(actor_id) else {
            return Err(PushRefusal::ActorSuspended);
        };
        if now_ms < wakeup.issued_at_ms {
            return Err(PushRefusal::WakeupNotYetValid);
        }
        if now_ms >= wakeup.expires_at_ms {
            return Err(PushRefusal::WakeupExpired);
        }
        let frame_json = wakeup.to_zero_payload_json()?;
        let mut targets = Vec::new();
        let mut policy_refusal = None;
        for record in self
            .subscriptions
            .values()
            .filter(|record| record.actor_id == actor_id && record.revocation_epoch == epoch)
        {
            match validate_push_endpoint(&record.endpoint, &self.policy) {
                Ok(_url) => targets.push(WakeupDispatch {
                    actor_id: record.actor_id.clone(),
                    device_id: record.device_id.clone(),
                    endpoint: record.endpoint.clone(),
                    revocation_epoch: record.revocation_epoch,
                    device_generation: record.device_generation,
                    frame_json: frame_json.clone(),
                }),
                Err(err) => {
                    if policy_refusal.is_none() {
                        policy_refusal = Some(err);
                    }
                }
            }
        }
        if targets.is_empty() {
            return Err(policy_refusal.unwrap_or(PushRefusal::NoActiveSubscriptions));
        }
        Ok(targets)
    }

    pub fn verify_dispatch_fresh(&self, dispatch: &WakeupDispatch) -> Result<(), PushRefusal> {
        let _parsed = validate_push_endpoint(&dispatch.endpoint, &self.policy)?;
        let ActorPushStatus::Active { epoch } = self.actor_status(&dispatch.actor_id) else {
            return Err(PushRefusal::ActorSuspended);
        };
        if dispatch.revocation_epoch != epoch {
            return Err(PushRefusal::DeviceRevoked);
        }
        let Some(record) = self
            .subscriptions
            .get(&(dispatch.actor_id.clone(), dispatch.device_id.clone()))
        else {
            return Err(PushRefusal::DeviceRevoked);
        };
        if record.revocation_epoch != epoch
            || record.device_generation != dispatch.device_generation
            || record.endpoint != dispatch.endpoint
        {
            return Err(PushRefusal::DeviceRevoked);
        }
        let _verified = assert_zero_payload_wire_frame(&dispatch.frame_json)?;
        Ok(())
    }
}

fn decode_and_verify_p256dh(encoded: &str) -> Result<[u8; P256_UNCOMPRESSED_LEN], PushRefusal> {
    let raw = URL_SAFE_NO_PAD
        .decode(encoded)
        .map_err(|_err| PushRefusal::InvalidP256dhKey)?;
    let bytes: [u8; P256_UNCOMPRESSED_LEN] = raw
        .try_into()
        .map_err(|_err| PushRefusal::InvalidP256dhKey)?;
    if bytes.first() != Some(&0x04) {
        return Err(PushRefusal::InvalidP256dhKey);
    }
    let _parsed =
        P256PublicKey::from_sec1_bytes(&bytes).map_err(|_err| PushRefusal::InvalidP256dhKey)?;
    Ok(bytes)
}

fn decode_and_verify_auth(encoded: &str) -> Result<[u8; PUSH_AUTH_SECRET_LEN], PushRefusal> {
    let raw = URL_SAFE_NO_PAD
        .decode(encoded)
        .map_err(|_err| PushRefusal::InvalidAuthSecret)?;
    let bytes: [u8; PUSH_AUTH_SECRET_LEN] = raw
        .try_into()
        .map_err(|_err| PushRefusal::InvalidAuthSecret)?;
    if bytes == [0_u8; PUSH_AUTH_SECRET_LEN] {
        return Err(PushRefusal::InvalidAuthSecret);
    }
    Ok(bytes)
}

fn is_opaque_token(value: &str) -> bool {
    !value.is_empty()
        && value.len() <= MAX_OPAQUE_TOKEN_LEN
        && value
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'_' | b'-'))
}

pub(crate) fn is_valid_device_id(value: &str) -> bool {
    !value.is_empty()
        && value.len() <= MAX_DEVICE_ID_LEN
        && value
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'_' | b'-' | b'.'))
}
