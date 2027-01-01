use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

use http::StatusCode;
use norn_kernel::authz::ActorKind;

use crate::policy::LocalActor;
use crate::principal::registry::is_valid_provider_id;
use crate::refusal::{Refusal, codes};
use crate::uploads::hmac;

pub const SCIM_SYNC_SCOPE: &str = "identity.scim.sync";
pub const MIN_SCIM_TOKEN_BYTES: usize = 32;
pub const MAX_SCIM_TOKEN_BYTES: usize = 512;
const MAX_BREAK_GLASS_REASON_LEN: usize = 500;

#[cfg(not(target_arch = "wasm32"))]
fn ct_eq_digest(left: &[u8; 32], right: &[u8; 32]) -> bool {
    use subtle::ConstantTimeEq as _;
    bool::from(left.ct_eq(right))
}

#[cfg(target_arch = "wasm32")]
fn ct_eq_digest(left: &[u8; 32], right: &[u8; 32]) -> bool {
    let mut diff = 0_u8;
    for (a, b) in left.iter().zip(right.iter()) {
        diff |= a ^ b;
    }
    diff == 0
}

fn validate_secret_material(token: &str) -> Result<(), Refusal> {
    let bytes = token.as_bytes();
    if bytes.len() < MIN_SCIM_TOKEN_BYTES
        || bytes.len() > MAX_SCIM_TOKEN_BYTES
        || bytes
            .iter()
            .any(|byte| byte.is_ascii_control() || byte.is_ascii_whitespace())
        || bytes
            .first()
            .is_some_and(|first| bytes.iter().all(|byte| byte == first))
    {
        return Err(Refusal::invalid(format!(
            "secret must be {MIN_SCIM_TOKEN_BYTES}..={MAX_SCIM_TOKEN_BYTES} non-uniform printable non-whitespace bytes"
        )));
    }
    Ok(())
}

fn validate_key_id(key_id: &str) -> Result<(), Refusal> {
    if key_id.is_empty()
        || key_id.len() > 64
        || key_id.trim() != key_id
        || key_id
            .bytes()
            .any(|byte| byte.is_ascii_control() || byte.is_ascii_whitespace())
    {
        return Err(Refusal::invalid("key_id must be a non-empty identifier"));
    }
    Ok(())
}

fn scim_unauthorized() -> Refusal {
    Refusal::new(
        StatusCode::UNAUTHORIZED,
        "auth.unauthenticated",
        "SCIM authentication required",
        "supply a valid identity.scim.sync bearer token",
    )
}

fn scim_forbidden() -> Refusal {
    Refusal::new(
        StatusCode::FORBIDDEN,
        codes::AUTHZ_DENIED,
        "SCIM operation not authorized",
        "the presented credential does not hold identity.scim.sync for this provider",
    )
}

#[derive(Clone)]
struct ScimTokenSlot {
    key_id: String,
    digest: [u8; 32],
    expires_at_secs: Option<u64>,
}

impl ScimTokenSlot {
    fn from_raw(
        pepper: &[u8; 32],
        key_id: String,
        raw_token: &str,
        expires_at_secs: Option<u64>,
    ) -> Result<Self, Refusal> {
        validate_key_id(&key_id)?;
        validate_secret_material(raw_token)?;
        Ok(Self {
            key_id,
            digest: hmac(pepper, raw_token.as_bytes()),
            expires_at_secs,
        })
    }

    fn matches(&self, candidate_digest: &[u8; 32], now_secs: u64) -> bool {
        let digest_ok = ct_eq_digest(&self.digest, candidate_digest);
        let time_ok = self.expires_at_secs.is_none_or(|exp| now_secs < exp);
        digest_ok && time_ok
    }
}

#[cfg(not(target_arch = "wasm32"))]
fn zeroize_key_bytes(bytes: &mut [u8; 32]) {
    use zeroize::Zeroize as _;
    bytes.zeroize();
}

#[cfg(target_arch = "wasm32")]
fn zeroize_key_bytes(bytes: &mut [u8; 32]) {
    bytes.fill(0);
}

fn parse_bearer_token(header: &str) -> Option<&str> {
    let (scheme, rest) = header.split_once(' ')?;
    if !scheme.eq_ignore_ascii_case("bearer") {
        return None;
    }
    let token = rest.trim_start_matches(' ');
    (!token.is_empty()
        && !token
            .bytes()
            .any(|byte| byte.is_ascii_whitespace() || byte.is_ascii_control()))
    .then_some(token)
}

#[derive(Debug)]
pub struct ScimSyncWitness {
    provider_id: String,
    key_id: String,
    scope: &'static str,
    issued_generation: u64,
    live_generation: Arc<AtomicU64>,
}

impl ScimSyncWitness {
    #[must_use]
    pub fn provider_id(&self) -> &str {
        &self.provider_id
    }

    #[must_use]
    pub fn key_id(&self) -> &str {
        &self.key_id
    }

    #[must_use]
    pub const fn scope(&self) -> &'static str {
        self.scope
    }

    #[must_use]
    pub fn is_still_valid(&self) -> bool {
        self.live_generation.load(Ordering::Acquire) == self.issued_generation
    }

    pub(crate) fn verify_live(&self) -> Result<(), Refusal> {
        if self.is_still_valid() {
            Ok(())
        } else {
            Err(scim_unauthorized())
        }
    }

    #[must_use]
    pub fn as_local_actor(&self) -> LocalActor {
        LocalActor::from_principal(&crate::principal::Principal {
            subject_id: format!("service:scim.{}", self.provider_id),
            actor_kind: ActorKind::Service,
            org_id: String::new(),
            environment_id: None,
            roles: vec![self.scope.to_owned()],
            auth_method: "api_key".to_owned(),
            role_table: "scim-sync/1",
            accountable_person: None,
            responsible_person: None,
            attributes: std::collections::BTreeMap::new(),
        })
    }
}

pub struct ScimBearerGate {
    provider_id: String,
    pepper: [u8; 32],
    primary: Option<ScimTokenSlot>,
    secondary: Option<ScimTokenSlot>,
    revocation_generation: Arc<AtomicU64>,
}

impl Drop for ScimBearerGate {
    fn drop(&mut self) {
        zeroize_key_bytes(&mut self.pepper);
    }
}

impl ScimBearerGate {
    pub fn new(
        provider_id: String,
        pepper: [u8; 32],
        key_id: String,
        raw_token: &str,
        expires_at_secs: Option<u64>,
    ) -> Result<Self, Refusal> {
        if !is_valid_provider_id(&provider_id) {
            return Err(Refusal::invalid("invalid provider_id for SCIM bearer gate"));
        }
        let primary = ScimTokenSlot::from_raw(&pepper, key_id, raw_token, expires_at_secs)?;
        Ok(Self {
            provider_id,
            pepper,
            primary: Some(primary),
            secondary: None,
            revocation_generation: Arc::new(AtomicU64::new(0)),
        })
    }

    #[must_use]
    pub fn provider_id(&self) -> &str {
        &self.provider_id
    }

    #[must_use]
    pub fn revocation_generation(&self) -> u64 {
        self.revocation_generation.load(Ordering::Acquire)
    }

    #[must_use]
    pub fn active_key_ids(&self) -> Vec<&str> {
        let mut ids = Vec::new();
        if let Some(primary) = &self.primary {
            ids.push(primary.key_id.as_str());
        }
        if let Some(secondary) = &self.secondary {
            ids.push(secondary.key_id.as_str());
        }
        ids
    }

    pub fn rotate(
        &mut self,
        new_key_id: String,
        new_raw_token: &str,
        expires_at_secs: Option<u64>,
    ) -> Result<(), Refusal> {
        if self
            .primary
            .as_ref()
            .is_some_and(|slot| slot.key_id == new_key_id)
            || self
                .secondary
                .as_ref()
                .is_some_and(|slot| slot.key_id == new_key_id)
        {
            return Err(Refusal::invalid(
                "rotation key_id must differ from currently active SCIM keys",
            ));
        }
        let next =
            ScimTokenSlot::from_raw(&self.pepper, new_key_id, new_raw_token, expires_at_secs)?;
        let evicted_secondary = self.secondary.is_some();
        let previous = self.primary.replace(next);
        self.secondary = previous;
        if evicted_secondary {
            self.revocation_generation.fetch_add(1, Ordering::AcqRel);
        }
        Ok(())
    }

    pub fn retire_secondary(&mut self) {
        if self.secondary.take().is_some() {
            self.revocation_generation.fetch_add(1, Ordering::AcqRel);
        }
    }

    pub fn revoke_key(&mut self, key_id: &str) -> bool {
        let mut revoked = false;
        if self
            .primary
            .as_ref()
            .is_some_and(|slot| slot.key_id == key_id)
        {
            self.primary = None;
            revoked = true;
        }
        if self
            .secondary
            .as_ref()
            .is_some_and(|slot| slot.key_id == key_id)
        {
            self.secondary = None;
            revoked = true;
        }
        if revoked {
            self.revocation_generation.fetch_add(1, Ordering::AcqRel);
        }
        revoked
    }

    pub fn revoke_all(&mut self) {
        let had_keys = self.primary.take().is_some() | self.secondary.take().is_some();
        if had_keys {
            self.revocation_generation.fetch_add(1, Ordering::AcqRel);
        }
    }

    pub fn authorize(
        &self,
        authorization_header: Option<&str>,
        target_provider_id: &str,
        now_secs: u64,
    ) -> Result<ScimSyncWitness, Refusal> {
        let raw_header = authorization_header.ok_or_else(scim_unauthorized)?;
        let bearer = parse_bearer_token(raw_header).ok_or_else(scim_unauthorized)?;
        if bearer.len() < MIN_SCIM_TOKEN_BYTES || bearer.len() > MAX_SCIM_TOKEN_BYTES {
            return Err(scim_unauthorized());
        }
        let candidate_digest = hmac(&self.pepper, bearer.as_bytes());
        let primary_match = self
            .primary
            .as_ref()
            .is_some_and(|slot| slot.matches(&candidate_digest, now_secs));
        let secondary_match = self
            .secondary
            .as_ref()
            .is_some_and(|slot| slot.matches(&candidate_digest, now_secs));
        if !primary_match && !secondary_match {
            return Err(scim_unauthorized());
        }
        if self.provider_id != target_provider_id {
            return Err(scim_forbidden());
        }
        let matched_key_id = if primary_match {
            self.primary
                .as_ref()
                .map(|slot| slot.key_id.clone())
                .ok_or_else(scim_unauthorized)?
        } else {
            self.secondary
                .as_ref()
                .map(|slot| slot.key_id.clone())
                .ok_or_else(scim_unauthorized)?
        };
        Ok(ScimSyncWitness {
            provider_id: self.provider_id.clone(),
            key_id: matched_key_id,
            scope: SCIM_SYNC_SCOPE,
            issued_generation: self.revocation_generation.load(Ordering::Acquire),
            live_generation: Arc::clone(&self.revocation_generation),
        })
    }
}

#[derive(Debug, PartialEq, Eq)]
pub struct BreakGlassRecoveryWitness {
    operator_id: String,
    reason: String,
    verified_at_secs: u64,
}

impl BreakGlassRecoveryWitness {
    #[must_use]
    pub fn operator_id(&self) -> &str {
        &self.operator_id
    }

    #[must_use]
    pub fn reason(&self) -> &str {
        &self.reason
    }

    #[must_use]
    pub const fn verified_at_secs(&self) -> u64 {
        self.verified_at_secs
    }
}

pub struct BreakGlassRecoveryPolicy {
    pepper: [u8; 32],
    digest: [u8; 32],
}

impl Drop for BreakGlassRecoveryPolicy {
    fn drop(&mut self) {
        zeroize_key_bytes(&mut self.pepper);
    }
}

impl BreakGlassRecoveryPolicy {
    pub fn from_secret(pepper: [u8; 32], recovery_secret: &str) -> Result<Self, Refusal> {
        validate_secret_material(recovery_secret)?;
        Ok(Self {
            pepper,
            digest: hmac(&pepper, recovery_secret.as_bytes()),
        })
    }

    pub fn verify(
        &self,
        operator_id: &str,
        reason: &str,
        recovery_secret: &str,
        now_secs: u64,
    ) -> Result<BreakGlassRecoveryWitness, Refusal> {
        let valid_operator = operator_id
            .strip_prefix("user:")
            .is_some_and(|rest| !rest.is_empty() && rest.trim() == rest)
            && !operator_id.bytes().any(|byte| byte.is_ascii_control());
        let valid_reason = !reason.is_empty()
            && reason.trim() == reason
            && reason.len() <= MAX_BREAK_GLASS_REASON_LEN
            && !reason.bytes().any(|byte| byte.is_ascii_control());
        if !valid_operator || !valid_reason {
            return Err(Refusal::invalid(
                "break-glass recovery requires user:<id> operator and a non-empty reason",
            ));
        }
        let candidate = hmac(&self.pepper, recovery_secret.as_bytes());
        if !ct_eq_digest(&self.digest, &candidate) {
            return Err(Refusal::new(
                StatusCode::FORBIDDEN,
                codes::AUTHZ_DENIED,
                "invalid break-glass recovery witness",
                "the break-glass recovery credential failed verification",
            ));
        }
        Ok(BreakGlassRecoveryWitness {
            operator_id: operator_id.to_owned(),
            reason: reason.to_owned(),
            verified_at_secs: now_secs,
        })
    }
}
