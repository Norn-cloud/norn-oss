use std::collections::{BTreeMap, BTreeSet};
use std::sync::OnceLock;

use ed25519_dalek::{Signature, VerifyingKey};
use norn_checker::ifc::v2::lattice::LabelCatalog;
use norn_ir::MarkingId;
use norn_ir::canonical::canonical_json_of;
use norn_kernel::{ActionCallRecord, RefusalCategory};
use serde::{Deserialize, Serialize};

use crate::decide::{Principal, RefusalV2, refusal_v2};
use crate::defs::Definitions;

pub const CAPABILITY_FORMAT: &str = "norn/capability@1";
pub(crate) const DENIED: &str = "authz.denied";
const MISSING: &str = "authz.token_missing";
const INVALID: &str = "authz.token_invalid";
const MISMATCH: &str = "authz.token_mismatch";
const EXPIRED: &str = "authz.token_expired";
const REPLAYED: &str = "authz.token_replayed";
pub const REFRESH: &str = "Refresh permissions.";

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Decision {
    Allow,
    Deny,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ObjectRef {
    pub object_type: String,
    pub key: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Capability {
    pub actor: String,
    pub kind: String,
    pub roles: BTreeSet<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub clearance: Vec<MarkingId>,
    pub action_id: String,
    pub object: Option<ObjectRef>,
    pub scope: BTreeMap<String, String>,
    pub decision: Decision,
    pub issued_ms: u64,
    pub expires_ms: u64,
    pub nonce: String,
    pub policy_hash: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct CapabilityToken {
    pub claims: Capability,
    pub signature: String,
}

#[derive(Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct AuthzKeys {
    pub key: String,
    #[serde(default)]
    pub policies: BTreeMap<String, String>,
    #[serde(default)]
    pub scoped: BTreeSet<String>,
    #[serde(skip)]
    cached_key: OnceLock<(String, Option<VerifyingKey>)>,
}

impl Clone for AuthzKeys {
    fn clone(&self) -> Self {
        let cached_key = OnceLock::new();
        if let Some(entry) = self.cached_key.get() {
            let _set = cached_key.set(entry.clone());
        }
        Self {
            key: self.key.clone(),
            policies: self.policies.clone(),
            scoped: self.scoped.clone(),
            cached_key,
        }
    }
}

impl PartialEq for AuthzKeys {
    fn eq(&self, other: &Self) -> bool {
        self.key == other.key && self.policies == other.policies && self.scoped == other.scoped
    }
}

impl Eq for AuthzKeys {}

impl AuthzKeys {
    fn verifying_key(&self) -> Option<VerifyingKey> {
        let (cached_hex, cached_vk) = self
            .cached_key
            .get_or_init(|| (self.key.clone(), decode_verifying_key(&self.key)));
        if cached_hex == &self.key {
            *cached_vk
        } else {
            decode_verifying_key(&self.key)
        }
    }
}

impl Capability {
    #[must_use]
    pub fn signing_bytes(&self) -> Option<Vec<u8>> {
        let canonical = canonical_json_of(self).ok()?;
        let mut bytes = Vec::with_capacity(
            CAPABILITY_FORMAT
                .len()
                .saturating_add(1)
                .saturating_add(canonical.len()),
        );
        bytes.extend_from_slice(CAPABILITY_FORMAT.as_bytes());
        bytes.push(b'\n');
        bytes.extend_from_slice(&canonical);
        Some(bytes)
    }
}

#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct NonceRegistry {
    consumed: BTreeSet<String>,
    bound: BTreeMap<String, (String, String)>,
}

impl NonceRegistry {
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    #[must_use]
    pub fn is_consumed(&self, nonce: &str) -> bool {
        self.consumed.contains(nonce)
    }

    #[must_use]
    pub fn allows(&self, nonce: &str, action_id: &str, turn: &str) -> bool {
        if self.consumed.contains(nonce) {
            return false;
        }
        self.bound
            .get(nonce)
            .is_none_or(|(bound_action, bound_turn)| {
                bound_action == action_id && bound_turn == turn
            })
    }

    pub fn bind(&mut self, nonce: String, action_id: String, turn: String) {
        self.bound.entry(nonce).or_insert((action_id, turn));
    }

    pub fn consume(&mut self, nonce: String) {
        self.bound.remove(&nonce);
        self.consumed.insert(nonce);
    }
}

pub trait Authorize {
    fn authorize(
        &self,
        defs: &Definitions,
        access: &str,
        principal: &Principal,
        call: &ActionCallRecord,
    ) -> Result<(), String>;

    fn effective_clearance(&self, defs: &Definitions, principal: &Principal) -> Vec<MarkingId> {
        let _ = defs;
        principal.clearance.clone()
    }
}

pub struct TokenGate<'a> {
    pub token: Option<&'a CapabilityToken>,
    pub now_ms: u64,
    pub nonces: Option<&'a NonceRegistry>,
}

impl<'a> TokenGate<'a> {
    #[must_use]
    pub const fn new(token: Option<&'a CapabilityToken>, now_ms: u64) -> Self {
        Self {
            token,
            now_ms,
            nonces: None,
        }
    }

    #[must_use]
    pub const fn with_nonces(
        token: Option<&'a CapabilityToken>,
        now_ms: u64,
        nonces: &'a NonceRegistry,
    ) -> Self {
        Self {
            token,
            now_ms,
            nonces: Some(nonces),
        }
    }
}

impl Authorize for TokenGate<'_> {
    fn authorize(
        &self,
        defs: &Definitions,
        access: &str,
        principal: &Principal,
        call: &ActionCallRecord,
    ) -> Result<(), String> {
        let token = self.token.ok_or(MISSING)?;
        verify(&defs.authz, token).ok_or(INVALID)?;
        let claims = &token.claims;
        if claims.nonce.trim().is_empty() {
            return Err(INVALID.to_owned());
        }
        let matches = claims.actor == principal.subject
            && claims.kind == principal.kind
            && roles_match(&claims.roles, &principal.roles)
            && claims.action_id == call.action_id
            && claims.object.as_ref().is_none_or(|bound| {
                bound.object_type == call.object.object_type.as_str()
                    && bound.key == call.object.key
            })
            && claims.scope == defs.scope
            && defs.authz.policies.get(access) == Some(&claims.policy_hash);
        if !matches {
            return Err(MISMATCH.to_owned());
        }
        if self.now_ms.max(claims.issued_ms) >= claims.expires_ms {
            return Err(EXPIRED.to_owned());
        }
        if let Some(nonces) = self.nonces
            && !nonces.allows(&claims.nonce, &call.action_id, &call.turn)
        {
            return Err(REPLAYED.to_owned());
        }
        match claims.decision {
            Decision::Allow => Ok(()),
            Decision::Deny => Err(DENIED.to_owned()),
        }
    }

    fn effective_clearance(&self, defs: &Definitions, principal: &Principal) -> Vec<MarkingId> {
        let Some(token) = self.token else {
            return Vec::new();
        };
        let Some(claims) = verify_identity(defs, principal, token, self.now_ms, self.nonces) else {
            return Vec::new();
        };
        bound_clearance(&defs.catalog, &principal.clearance, &claims.clearance)
    }
}

fn verify_identity<'a>(
    defs: &Definitions,
    principal: &Principal,
    token: &'a CapabilityToken,
    now_ms: u64,
    nonces: Option<&NonceRegistry>,
) -> Option<&'a Capability> {
    verify(&defs.authz, token)?;
    let claims = &token.claims;
    if claims.nonce.trim().is_empty() {
        return None;
    }
    let policy_matches = defs
        .actions
        .get(&claims.action_id)
        .and_then(|action| defs.authz.policies.get(&action.def.access))
        == Some(&claims.policy_hash);
    let matches = claims.actor == principal.subject
        && claims.kind == principal.kind
        && roles_match(&claims.roles, &principal.roles)
        && claims.scope == defs.scope
        && policy_matches
        && now_ms.max(claims.issued_ms) < claims.expires_ms
        && nonces.is_none_or(|seen| !seen.is_consumed(&claims.nonce));
    matches.then_some(claims)
}

pub(crate) fn verified_query_clearance(
    defs: &Definitions,
    principal: &Principal,
    token: &CapabilityToken,
    now_ms: u64,
    nonces: &NonceRegistry,
) -> Vec<MarkingId> {
    let Some(claims) = verify_identity(defs, principal, token, now_ms, Some(nonces)) else {
        return Vec::new();
    };
    if claims.decision != Decision::Allow {
        return Vec::new();
    }
    bound_clearance(&defs.catalog, &principal.clearance, &claims.clearance)
}

pub(crate) fn token_is_authorized_for_binding(
    defs: &Definitions,
    principal: &Principal,
    token: &CapabilityToken,
    now_ms: u64,
    nonces: &NonceRegistry,
) -> bool {
    verify_identity(defs, principal, token, now_ms, Some(nonces))
        .is_some_and(|claims| claims.decision == Decision::Allow)
}

pub(crate) fn bound_clearance(
    catalog: &LabelCatalog,
    principal: &[MarkingId],
    token: &[MarkingId],
) -> Vec<MarkingId> {
    let Ok(token_label) = catalog.reading_label(token) else {
        return Vec::new();
    };
    let principal_known: Vec<&MarkingId> = principal
        .iter()
        .filter(|id| catalog.reading_label([*id]).is_ok())
        .collect();
    let Ok(principal_label) = catalog.reading_label(principal_known.iter().copied()) else {
        return Vec::new();
    };
    let mut bounded = BTreeSet::new();
    for id in principal_known {
        if catalog
            .reading_label([id])
            .is_ok_and(|label| catalog.flows_to(&label, &token_label))
        {
            bounded.insert(id.clone());
        }
    }
    for id in token {
        if catalog
            .reading_label([id])
            .is_ok_and(|label| catalog.flows_to(&label, &principal_label))
        {
            bounded.insert(id.clone());
        }
    }
    bounded.into_iter().collect()
}

fn is_claimed_role(claimed: &BTreeSet<String>, role: &str) -> bool {
    claimed.contains(role)
}

fn roles_match(claimed: &BTreeSet<String>, principal_roles: &[String]) -> bool {
    if principal_roles.len() < claimed.len() {
        return false;
    }
    let mut seen: BTreeSet<&str> = BTreeSet::new();
    for role in principal_roles {
        if !is_claimed_role(claimed, role.as_str()) {
            return false;
        }
        seen.insert(role.as_str());
    }
    seen.len() == claimed.len()
}

fn decode_verifying_key(key: &str) -> Option<VerifyingKey> {
    VerifyingKey::from_bytes(&unhex(key)?.try_into().ok()?).ok()
}

fn verify(authz: &AuthzKeys, token: &CapabilityToken) -> Option<()> {
    let key = authz.verifying_key()?;
    let signature = Signature::from_slice(&unhex(&token.signature)?).ok()?;
    key.verify_strict(&token.claims.signing_bytes()?, &signature)
        .ok()
}

#[must_use]
pub fn authority(principal: &Principal) -> BTreeSet<String> {
    principal.roles.iter().cloned().collect()
}

#[must_use]
pub fn hex(bytes: &[u8]) -> String {
    const DIGITS: &[u8; 16] = b"0123456789abcdef";
    let mut out = String::with_capacity(bytes.len().saturating_mul(2));
    for &byte in bytes {
        for nibble in [byte >> 4, byte & 0x0f] {
            if let Some(&ch) = DIGITS.get(usize::from(nibble)) {
                out.push(char::from(ch));
            }
        }
    }
    out
}

fn hex_nibble(byte: u8) -> Option<u8> {
    match byte {
        b'0'..=b'9' => Some(byte.saturating_sub(b'0')),
        b'a'..=b'f' => Some(byte.saturating_sub(b'a').saturating_add(10)),
        b'A'..=b'F' => Some(byte.saturating_sub(b'A').saturating_add(10)),
        _ => None,
    }
}

fn unhex(text: &str) -> Option<Vec<u8>> {
    let (pairs, rem) = text.as_bytes().as_chunks::<2>();
    if !rem.is_empty() {
        return None;
    }
    let mut out = Vec::with_capacity(pairs.len());
    for &[hi, lo] in pairs {
        out.push((hex_nibble(hi)? << 4) | hex_nibble(lo)?);
    }
    Some(out)
}

#[must_use]
pub(crate) fn token_refusal(code: &str) -> Option<RefusalV2> {
    let message = match code {
        MISSING => "no permission token was presented for this action",
        INVALID => "the permission token's signature does not verify",
        MISMATCH => {
            "the permission token is no longer matches the actor, roles, action, object, scope or policy"
        }
        EXPIRED => "the permission token has expired",
        REPLAYED => "the permission token's nonce has already been used",
        _ => return None,
    };
    Some(refusal_v2(
        code,
        RefusalCategory::Permission,
        message,
        REFRESH,
        true,
        None,
    ))
}
