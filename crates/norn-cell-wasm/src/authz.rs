use std::collections::{BTreeMap, BTreeSet};

use ed25519_dalek::{Signature, VerifyingKey};
use norn_ir::canonical::canonical_json_of;
use norn_kernel::{ActionCallRecord, RefusalCategory};
use serde::{Deserialize, Serialize};

use crate::decide::{Principal, REFUSAL_FORMAT, RefusalV2};
use crate::defs::Definitions;

pub const CAPABILITY_FORMAT: &str = "norn/capability@1";
pub(crate) const DENIED: &str = "authz.denied";
const MISSING: &str = "authz.token_missing";
const INVALID: &str = "authz.token_invalid";
const MISMATCH: &str = "authz.token_mismatch";
const EXPIRED: &str = "authz.token_expired";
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

#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct AuthzKeys {
    pub key: String,
    #[serde(default)]
    pub policies: BTreeMap<String, String>,
}

impl Capability {
    #[must_use]
    pub fn signing_bytes(&self) -> Option<Vec<u8>> {
        let mut bytes = format!("{CAPABILITY_FORMAT}\n").into_bytes();
        bytes.extend(canonical_json_of(self).ok()?);
        Some(bytes)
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
}

pub struct TokenGate<'a> {
    pub token: Option<&'a CapabilityToken>,
    pub now_ms: u64,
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
        verify(&defs.authz.key, token).ok_or(INVALID)?;
        let claims = &token.claims;
        let object = ObjectRef {
            object_type: call.object.object_type.as_str().to_owned(),
            key: call.object.key.clone(),
        };
        let matches = claims.actor == principal.subject
            && claims.kind == principal.kind
            && claims.roles == authority(principal)
            && claims.action_id == call.action_id
            && claims.object.as_ref().is_none_or(|bound| *bound == object)
            && claims.scope == defs.scope
            && defs.authz.policies.get(access) == Some(&claims.policy_hash);
        if !matches {
            return Err(MISMATCH.to_owned());
        }
        if self.now_ms.max(claims.issued_ms) >= claims.expires_ms {
            return Err(EXPIRED.to_owned());
        }
        match claims.decision {
            Decision::Allow => Ok(()),
            Decision::Deny => Err(DENIED.to_owned()),
        }
    }
}

fn verify(key: &str, token: &CapabilityToken) -> Option<()> {
    let key = VerifyingKey::from_bytes(&unhex(key)?.try_into().ok()?).ok()?;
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
    bytes
        .iter()
        .flat_map(|byte| [byte >> 4, byte & 0x0f])
        .filter_map(|nibble| char::from_digit(u32::from(nibble), 16))
        .collect()
}

fn unhex(text: &str) -> Option<Vec<u8>> {
    let bytes = text.as_bytes();
    if !bytes.len().is_multiple_of(2) || !bytes.iter().all(u8::is_ascii_hexdigit) {
        return None;
    }
    bytes
        .chunks(2)
        .map(|pair| u8::from_str_radix(std::str::from_utf8(pair).ok()?, 16).ok())
        .collect()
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
        _ => return None,
    };
    Some(RefusalV2 {
        format: REFUSAL_FORMAT.to_owned(),
        retryable: true,
        reason: None,
        code: code.to_owned(),
        category: RefusalCategory::Permission,
        message: message.to_owned(),
        explanation: REFRESH.to_owned(),
    })
}
