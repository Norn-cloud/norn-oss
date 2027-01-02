use std::collections::BTreeMap;
#[cfg(not(target_arch = "wasm32"))]
use std::collections::BTreeSet;

use base64::{Engine as _, engine::general_purpose::URL_SAFE_NO_PAD};
use ed25519_dalek::{Signature as Ed25519Signature, VerifyingKey as Ed25519VerifyingKey};
use http::StatusCode;
use p256::ecdsa::{
    DerSignature as P256DerSignature, Signature as P256Signature, VerifyingKey as P256VerifyingKey,
    signature::Verifier as _,
};
use serde::{Deserialize, Serialize};
use sha2::{Digest as _, Sha256};

use crate::companion::{constant_time_eq, is_sha256_hex, is_valid_actor_id};
use crate::refusal::{Refusal, RefusalCategory};

pub const CHALLENGE_NONCE_BYTES: usize = 32;
pub const DEFAULT_CHALLENGE_TTL_MS: u64 = 120_000;
pub const MAX_CHALLENGE_TTL_MS: u64 = 300_000;
pub const MIN_AUTHENTICATOR_DATA_BYTES: usize = 37;
pub const FLAG_UP: u8 = 0x01;
pub const FLAG_UV: u8 = 0x04;
pub const FLAG_AT: u8 = 0x40;
pub const FLAG_ED: u8 = 0x80;
pub const WEBAUTHN_GET_TYPE: &str = "webauthn.get";
pub const WEBAUTHN_CREATE_TYPE: &str = "webauthn.create";
pub const WEBAUTHN_CREATE_ACTION: &str = "webauthn.create";
pub const PASSKEY_ENROLL_ACTION: &str = "companion.passkey.enroll";
pub const PASSKEY_REVOKE_ACTION: &str = "companion.passkey.revoke";

const MAX_PENDING_CHALLENGES: usize = 4096;
const MAX_CONSUMED_CHALLENGES: usize = 4096;
pub(crate) const MAX_PENDING_CHALLENGES_PER_ACTOR: usize = 16;
pub(crate) const MAX_CHALLENGES_PER_ACTOR_WINDOW: usize = 32;
const MAX_IDENTIFIER_LEN: usize = 256;
const MAX_RP_ID_LEN: usize = 253;
const MAX_ORIGIN_LEN: usize = 512;
const MAX_CLIENT_DATA_BYTES: usize = 4096;
const MAX_AUTH_DATA_BYTES: usize = 16_384;
const MAX_SIGNATURE_BYTES: usize = 128;
#[cfg(not(target_arch = "wasm32"))]
const ATTESTED_CRED_HEADER_BYTES: usize = MIN_AUTHENTICATOR_DATA_BYTES + 16 + 2;
#[cfg(not(target_arch = "wasm32"))]
const MAX_ATTESTED_CRED_ID_BYTES: usize = 1023;
#[cfg(not(target_arch = "wasm32"))]
const MAX_CBOR_EXTENSION_DEPTH: u8 = 8;
const CHALLENGE_ID_DOMAIN: &[u8] = b"norn.stepup.challenge-id/1\0";
const EVIDENCE_DIGEST_DOMAIN: &[u8] = b"norn.stepup.evidence/1\0";

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ChallengePurpose {
    Registration,
    StepUp,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PasskeyStatus {
    Active,
    Revoked,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PasskeyPublicKey {
    Es256(P256VerifyingKey),
    Ed25519(Ed25519VerifyingKey),
}

impl PasskeyPublicKey {
    pub fn from_es256_sec1(bytes: &[u8]) -> Result<Self, StepUpRefusal> {
        let key = P256VerifyingKey::from_sec1_bytes(bytes)
            .map_err(|_err| StepUpRefusal::InvalidPublicKey)?;
        Ok(Self::Es256(key))
    }

    #[must_use]
    pub fn stored_bytes(&self) -> Vec<u8> {
        match self {
            Self::Es256(key) => key.to_sec1_point(false).as_bytes().to_vec(),
            Self::Ed25519(key) => key.as_bytes().to_vec(),
        }
    }

    pub fn from_stored(algorithm: i32, bytes: &[u8]) -> Result<Self, StepUpRefusal> {
        match algorithm {
            -7 => Self::from_es256_sec1(bytes),
            -8 => {
                let raw: [u8; 32] = bytes
                    .try_into()
                    .map_err(|_err| StepUpRefusal::InvalidPublicKey)?;
                Self::from_ed25519_bytes(&raw)
            }
            _ => Err(StepUpRefusal::InvalidPublicKey),
        }
    }

    pub fn from_es256_xy(x: &[u8; 32], y: &[u8; 32]) -> Result<Self, StepUpRefusal> {
        let mut sec1 = [0_u8; 65];
        if let Some(prefix) = sec1.first_mut() {
            *prefix = 0x04;
        }
        if let Some(x_dst) = sec1.get_mut(1..33) {
            x_dst.copy_from_slice(x);
        }
        if let Some(y_dst) = sec1.get_mut(33..65) {
            y_dst.copy_from_slice(y);
        }
        Self::from_es256_sec1(&sec1)
    }

    pub fn from_ed25519_bytes(bytes: &[u8; 32]) -> Result<Self, StepUpRefusal> {
        let key = Ed25519VerifyingKey::from_bytes(bytes)
            .map_err(|_err| StepUpRefusal::InvalidPublicKey)?;
        if key.is_weak() {
            return Err(StepUpRefusal::InvalidPublicKey);
        }
        Ok(Self::Ed25519(key))
    }

    #[must_use]
    pub const fn cose_algorithm(&self) -> i32 {
        match self {
            Self::Es256(_) => -7,
            Self::Ed25519(_) => -8,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RegisteredPasskey {
    credential_id: String,
    actor_id: String,
    rp_id: String,
    public_key: PasskeyPublicKey,
    sign_count: u32,
    status: PasskeyStatus,
    revoked_seq: u64,
}

impl RegisteredPasskey {
    pub fn register(
        credential_id: impl Into<String>,
        actor_id: impl Into<String>,
        rp_id: impl Into<String>,
        public_key: PasskeyPublicKey,
        initial_sign_count: u32,
    ) -> Result<Self, StepUpRefusal> {
        let credential_id = credential_id.into();
        let actor_id = actor_id.into();
        let rp_id = rp_id.into();
        if !is_valid_credential_id(&credential_id) {
            return Err(StepUpRefusal::InvalidCredentialId);
        }
        if !is_valid_actor_id(&actor_id) {
            return Err(StepUpRefusal::InvalidActorId);
        }
        if !is_valid_rp_id(&rp_id) {
            return Err(StepUpRefusal::InvalidRpId);
        }
        Ok(Self {
            credential_id,
            actor_id,
            rp_id,
            public_key,
            sign_count: initial_sign_count,
            status: PasskeyStatus::Active,
            revoked_seq: 0,
        })
    }

    #[cfg(not(target_arch = "wasm32"))]
    pub(crate) fn restore(
        credential_id: String,
        actor_id: String,
        rp_id: String,
        public_key: PasskeyPublicKey,
        sign_count: u32,
        status: PasskeyStatus,
        revoked_seq: u64,
    ) -> Result<Self, StepUpRefusal> {
        if (status == PasskeyStatus::Active && revoked_seq != 0)
            || (status == PasskeyStatus::Revoked && revoked_seq == 0)
        {
            return Err(StepUpRefusal::CredentialRevoked);
        }
        let mut passkey = Self::register(credential_id, actor_id, rp_id, public_key, sign_count)?;
        passkey.status = status;
        passkey.revoked_seq = revoked_seq;
        Ok(passkey)
    }

    pub const fn revoke(&mut self) {
        self.status = PasskeyStatus::Revoked;
    }

    #[cfg(not(target_arch = "wasm32"))]
    pub(crate) const fn revoke_with_seq(&mut self, seq: u64) {
        self.status = PasskeyStatus::Revoked;
        self.revoked_seq = seq;
    }

    #[cfg(not(target_arch = "wasm32"))]
    #[must_use]
    pub(crate) const fn revoked_seq(&self) -> u64 {
        self.revoked_seq
    }

    #[must_use]
    pub fn credential_id(&self) -> &str {
        &self.credential_id
    }

    #[must_use]
    pub fn actor_id(&self) -> &str {
        &self.actor_id
    }

    #[must_use]
    pub fn rp_id(&self) -> &str {
        &self.rp_id
    }

    #[must_use]
    pub const fn public_key(&self) -> &PasskeyPublicKey {
        &self.public_key
    }

    #[must_use]
    pub const fn sign_count(&self) -> u32 {
        self.sign_count
    }

    #[must_use]
    pub const fn status(&self) -> PasskeyStatus {
        self.status
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StepUpChallengeRequest {
    pub actor_id: String,
    pub proposal_digest: String,
    pub action_id: String,
    pub rp_id: String,
    pub expected_origin: String,
    pub ttl_ms: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct StepUpChallenge {
    challenge_id: String,
    challenge: String,
    purpose: ChallengePurpose,
    actor_id: String,
    proposal_digest: String,
    action_id: String,
    rp_id: String,
    expected_origin: String,
    issued_at_ms: u64,
    expires_at_ms: u64,
}

#[cfg(not(target_arch = "wasm32"))]
pub(crate) struct ChallengeRestore {
    pub(crate) challenge_id: String,
    pub(crate) challenge: String,
    pub(crate) purpose: ChallengePurpose,
    pub(crate) actor_id: String,
    pub(crate) proposal_digest: String,
    pub(crate) action_id: String,
    pub(crate) rp_id: String,
    pub(crate) expected_origin: String,
    pub(crate) issued_at_ms: u64,
    pub(crate) expires_at_ms: u64,
}

impl StepUpChallenge {
    #[cfg(not(target_arch = "wasm32"))]
    fn validate_restored(
        &self,
        expected_rp_id: Option<&str>,
        expected_origin: Option<&str>,
    ) -> Result<(), StepUpRefusal> {
        if !is_sha256_hex(&self.challenge_id) {
            return Err(StepUpRefusal::ChallengeMismatch);
        }
        let decoded = URL_SAFE_NO_PAD
            .decode(&self.challenge)
            .map_err(|_err| StepUpRefusal::ChallengeMismatch)?;
        let nonce: [u8; CHALLENGE_NONCE_BYTES] = decoded
            .try_into()
            .map_err(|_err| StepUpRefusal::ChallengeMismatch)?;
        if nonce == [0_u8; CHALLENGE_NONCE_BYTES]
            || derive_challenge_id(&nonce) != self.challenge_id
        {
            return Err(StepUpRefusal::ChallengeMismatch);
        }
        if !is_valid_actor_id(&self.actor_id)
            || !is_sha256_hex(&self.proposal_digest)
            || !is_valid_identifier(&self.action_id)
            || (self.purpose == ChallengePurpose::Registration)
                != (self.action_id == WEBAUTHN_CREATE_ACTION)
            || !is_valid_rp_id(&self.rp_id)
            || !is_valid_origin_for_rp_id(&self.expected_origin, &self.rp_id)
            || expected_rp_id.is_some_and(|rp_id| self.rp_id != rp_id)
            || expected_origin.is_some_and(|origin| self.expected_origin != origin)
            || self.expires_at_ms <= self.issued_at_ms
            || self.expires_at_ms.saturating_sub(self.issued_at_ms) > MAX_CHALLENGE_TTL_MS
        {
            return Err(StepUpRefusal::ChallengeMismatch);
        }
        Ok(())
    }

    #[must_use]
    pub fn challenge_id(&self) -> &str {
        &self.challenge_id
    }

    #[must_use]
    pub fn challenge(&self) -> &str {
        &self.challenge
    }

    #[must_use]
    pub const fn purpose(&self) -> ChallengePurpose {
        self.purpose
    }

    #[must_use]
    pub fn actor_id(&self) -> &str {
        &self.actor_id
    }

    #[must_use]
    pub fn proposal_digest(&self) -> &str {
        &self.proposal_digest
    }

    #[must_use]
    pub fn action_id(&self) -> &str {
        &self.action_id
    }

    #[must_use]
    pub fn rp_id(&self) -> &str {
        &self.rp_id
    }

    #[must_use]
    pub fn expected_origin(&self) -> &str {
        &self.expected_origin
    }

    #[must_use]
    pub const fn issued_at_ms(&self) -> u64 {
        self.issued_at_ms
    }

    #[must_use]
    pub const fn expires_at_ms(&self) -> u64 {
        self.expires_at_ms
    }

    #[cfg(not(target_arch = "wasm32"))]
    pub(crate) fn restore(parts: ChallengeRestore) -> Self {
        Self {
            challenge_id: parts.challenge_id,
            challenge: parts.challenge,
            purpose: parts.purpose,
            actor_id: parts.actor_id,
            proposal_digest: parts.proposal_digest,
            action_id: parts.action_id,
            rp_id: parts.rp_id,
            expected_origin: parts.expected_origin,
            issued_at_ms: parts.issued_at_ms,
            expires_at_ms: parts.expires_at_ms,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct WebAuthnAssertion {
    pub challenge_id: String,
    pub credential_id: String,
    pub client_data_json_b64: String,
    pub authenticator_data_b64: String,
    pub signature_b64: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct StepUpAuditEvidence {
    pub actor_id: String,
    pub credential_id: String,
    pub proposal_digest: String,
    pub action_id: String,
    pub verified_at_ms: u64,
    pub sign_count: u32,
    pub auth_evidence_digest: String,
}

#[doc = r#"```compile_fail,E0451
use norn_api::companion::VerifiedStepUpApproval;

let _forged = VerifiedStepUpApproval {
    actor_id: "user:approver".to_owned(),
    credential_id: "cred-1".to_owned(),
    proposal_digest: "0".repeat(64),
    action_id: "proposal.approve".to_owned(),
    verified_at_ms: 1,
    sign_count: 1,
    auth_evidence_digest: "0".repeat(64),
};
```"#]
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VerifiedStepUpApproval {
    actor_id: String,
    credential_id: String,
    proposal_digest: String,
    action_id: String,
    verified_at_ms: u64,
    sign_count: u32,
    auth_evidence_digest: String,
}

impl VerifiedStepUpApproval {
    #[must_use]
    pub fn actor_id(&self) -> &str {
        &self.actor_id
    }

    #[must_use]
    pub fn credential_id(&self) -> &str {
        &self.credential_id
    }

    #[must_use]
    pub fn proposal_digest(&self) -> &str {
        &self.proposal_digest
    }

    #[must_use]
    pub fn action_id(&self) -> &str {
        &self.action_id
    }

    #[must_use]
    pub const fn verified_at_ms(&self) -> u64 {
        self.verified_at_ms
    }

    #[must_use]
    pub const fn sign_count(&self) -> u32 {
        self.sign_count
    }

    #[must_use]
    pub fn auth_evidence_digest(&self) -> &str {
        &self.auth_evidence_digest
    }

    #[must_use]
    pub fn matches_approval(&self, actor_id: &str, proposal_digest: &str, action_id: &str) -> bool {
        self.actor_id == actor_id
            && constant_time_eq(self.proposal_digest.as_bytes(), proposal_digest.as_bytes())
            && self.action_id == action_id
    }

    #[must_use]
    pub fn to_audit_evidence(&self) -> StepUpAuditEvidence {
        StepUpAuditEvidence {
            actor_id: self.actor_id.clone(),
            credential_id: self.credential_id.clone(),
            proposal_digest: self.proposal_digest.clone(),
            action_id: self.action_id.clone(),
            verified_at_ms: self.verified_at_ms,
            sign_count: self.sign_count,
            auth_evidence_digest: self.auth_evidence_digest.clone(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum StepUpRefusal {
    EntropyUnavailable,
    InvalidActorId,
    InvalidActionId,
    InvalidProposalDigest,
    InvalidCredentialId,
    InvalidPublicKey,
    InvalidRpId,
    InvalidOrigin,
    InvalidTtl,
    TimestampOverflow,
    InvalidNonce,
    ChallengeCollision,
    ChallengeStoreFull,
    ChallengeUnknownOrConsumed,
    ChallengeExpired,
    ChallengeNotYetValid,
    ChallengePurposeMismatch,
    ActorMismatch,
    CredentialMismatch,
    CredentialRevoked,
    RpIdMismatch,
    ProposalDigestMismatch,
    ActionMismatch,
    MalformedClientData,
    InvalidAssertionType,
    ChallengeMismatch,
    OriginMismatch,
    CrossOriginNotAllowed,
    MalformedAuthenticatorData,
    RpIdHashMismatch,
    UserPresenceRequired,
    UserVerificationRequired,
    MalformedSignature,
    InvalidSignature,
    SignCountRollback { stored: u32, received: u32 },
}

impl StepUpRefusal {
    #[must_use]
    pub const fn code(&self) -> &'static str {
        match self {
            Self::EntropyUnavailable => "companion.step_up.entropy_unavailable",
            Self::InvalidActorId => "companion.step_up.invalid_actor_id",
            Self::InvalidActionId => "companion.step_up.invalid_action_id",
            Self::InvalidProposalDigest => "companion.step_up.invalid_proposal_digest",
            Self::InvalidCredentialId => "companion.step_up.invalid_credential_id",
            Self::InvalidPublicKey => "companion.step_up.invalid_public_key",
            Self::InvalidRpId => "companion.step_up.invalid_rp_id",
            Self::InvalidOrigin => "companion.step_up.invalid_origin",
            Self::InvalidTtl => "companion.step_up.invalid_ttl",
            Self::TimestampOverflow => "companion.step_up.timestamp_overflow",
            Self::InvalidNonce => "companion.step_up.invalid_nonce",
            Self::ChallengeCollision => "companion.step_up.challenge_collision",
            Self::ChallengeStoreFull => "companion.step_up.challenge_store_full",
            Self::ChallengeUnknownOrConsumed => "companion.step_up.challenge_unknown_or_consumed",
            Self::ChallengeExpired => "companion.step_up.challenge_expired",
            Self::ChallengeNotYetValid => "companion.step_up.challenge_not_yet_valid",
            Self::ChallengePurposeMismatch => "companion.step_up.challenge_purpose_mismatch",
            Self::ActorMismatch => "companion.step_up.actor_mismatch",
            Self::CredentialMismatch => "companion.step_up.credential_mismatch",
            Self::CredentialRevoked => "companion.step_up.credential_revoked",
            Self::RpIdMismatch => "companion.step_up.rp_id_mismatch",
            Self::ProposalDigestMismatch => "companion.step_up.proposal_digest_mismatch",
            Self::ActionMismatch => "companion.step_up.action_mismatch",
            Self::MalformedClientData => "companion.step_up.malformed_client_data",
            Self::InvalidAssertionType => "companion.step_up.invalid_assertion_type",
            Self::ChallengeMismatch => "companion.step_up.challenge_mismatch",
            Self::OriginMismatch => "companion.step_up.origin_mismatch",
            Self::CrossOriginNotAllowed => "companion.step_up.cross_origin_not_allowed",
            Self::MalformedAuthenticatorData => "companion.step_up.malformed_authenticator_data",
            Self::RpIdHashMismatch => "companion.step_up.rp_id_hash_mismatch",
            Self::UserPresenceRequired => "companion.step_up.user_presence_required",
            Self::UserVerificationRequired => "companion.step_up.user_verification_required",
            Self::MalformedSignature => "companion.step_up.malformed_signature",
            Self::InvalidSignature => "companion.step_up.invalid_signature",
            Self::SignCountRollback { .. } => "companion.step_up.sign_count_rollback",
        }
    }
}

impl From<StepUpRefusal> for Refusal {
    fn from(value: StepUpRefusal) -> Self {
        let code = value.code();
        match value {
            StepUpRefusal::EntropyUnavailable => Self::new(
                StatusCode::INTERNAL_SERVER_ERROR,
                code,
                "step-up challenge entropy unavailable",
                "the cell could not read cryptographic randomness for a step-up challenge",
            )
            .with_category(RefusalCategory::Internal),
            StepUpRefusal::ChallengeStoreFull => Self::new(
                StatusCode::TOO_MANY_REQUESTS,
                code,
                "pending step-up challenge capacity reached",
                "wait for existing challenges to expire or complete before minting another",
            )
            .with_category(RefusalCategory::Limit),
            StepUpRefusal::ChallengeCollision
            | StepUpRefusal::ChallengeUnknownOrConsumed
            | StepUpRefusal::ChallengeExpired
            | StepUpRefusal::ChallengeNotYetValid
            | StepUpRefusal::SignCountRollback { .. } => Self::new(
                StatusCode::CONFLICT,
                code,
                "step-up approval challenge rejected",
                "mint a fresh step-up challenge with an uncloned authenticator",
            )
            .with_category(RefusalCategory::Conflict),
            StepUpRefusal::InvalidActorId
            | StepUpRefusal::InvalidActionId
            | StepUpRefusal::InvalidProposalDigest
            | StepUpRefusal::InvalidCredentialId
            | StepUpRefusal::InvalidPublicKey
            | StepUpRefusal::InvalidRpId
            | StepUpRefusal::InvalidOrigin
            | StepUpRefusal::InvalidTtl
            | StepUpRefusal::TimestampOverflow
            | StepUpRefusal::InvalidNonce
            | StepUpRefusal::MalformedClientData
            | StepUpRefusal::InvalidAssertionType
            | StepUpRefusal::MalformedAuthenticatorData
            | StepUpRefusal::MalformedSignature => Self::new(
                StatusCode::BAD_REQUEST,
                code,
                "malformed step-up approval payload",
                "supply valid WebAuthn assertion and challenge parameters",
            )
            .with_category(RefusalCategory::Invalid),
            StepUpRefusal::ActorMismatch
            | StepUpRefusal::ChallengePurposeMismatch
            | StepUpRefusal::CredentialMismatch
            | StepUpRefusal::CredentialRevoked
            | StepUpRefusal::RpIdMismatch
            | StepUpRefusal::ProposalDigestMismatch
            | StepUpRefusal::ActionMismatch
            | StepUpRefusal::ChallengeMismatch
            | StepUpRefusal::OriginMismatch
            | StepUpRefusal::CrossOriginNotAllowed
            | StepUpRefusal::RpIdHashMismatch
            | StepUpRefusal::UserPresenceRequired
            | StepUpRefusal::UserVerificationRequired
            | StepUpRefusal::InvalidSignature => Self::new(
                StatusCode::FORBIDDEN,
                code,
                "step-up passkey verification refused",
                "complete user-verified WebAuthn authentication bound to this proposal and origin",
            )
            .with_category(RefusalCategory::Permission),
        }
    }
}

#[derive(Deserialize)]
struct CollectedClientData {
    #[serde(rename = "type")]
    ceremony_type: String,
    challenge: String,
    origin: String,
    #[serde(default, rename = "crossOrigin")]
    cross_origin: Option<bool>,
}

#[cfg(not(target_arch = "wasm32"))]
pub(crate) struct RegistrationProof<'a> {
    pub(crate) credential_id: &'a str,
    pub(crate) challenge_id: &'a str,
    pub(crate) rp_id: &'a str,
    pub(crate) expected_origin: &'a str,
    pub(crate) public_key: &'a PasskeyPublicKey,
    pub(crate) client_data_json_b64: &'a str,
    pub(crate) authenticator_data_b64: &'a str,
    pub(crate) proof_signature_b64: &'a str,
}

#[derive(Debug, Clone, Default)]
pub struct ChallengeStore {
    pending: BTreeMap<String, StepUpChallenge>,
    consumed: BTreeMap<String, (String, u64)>,
}

impl ChallengeStore {
    #[must_use]
    pub const fn new() -> Self {
        Self {
            pending: BTreeMap::new(),
            consumed: BTreeMap::new(),
        }
    }

    #[must_use]
    pub fn pending_len(&self) -> usize {
        self.pending.len()
    }

    #[cfg(not(target_arch = "wasm32"))]
    #[must_use]
    pub(crate) fn consumed_len(&self) -> usize {
        self.consumed.len()
    }

    pub fn prune_expired(&mut self, now_ms: u64) -> usize {
        let before = self.pending.len().saturating_add(self.consumed.len());
        self.pending
            .retain(|_id, challenge| challenge.expires_at_ms > now_ms);
        self.consumed
            .retain(|_id, (_actor_id, expires_at_ms)| *expires_at_ms > now_ms);
        let after = self.pending.len().saturating_add(self.consumed.len());
        before.saturating_sub(after)
    }

    #[cfg(not(target_arch = "wasm32"))]
    pub(crate) fn pending_snapshot(&self) -> Vec<StepUpChallenge> {
        self.pending.values().cloned().collect()
    }

    #[cfg(not(target_arch = "wasm32"))]
    pub(crate) fn consumed_snapshot(&self) -> Vec<(String, String, u64)> {
        self.consumed
            .iter()
            .map(|(id, (actor_id, expires))| (id.clone(), actor_id.clone(), *expires))
            .collect()
    }

    #[cfg(not(target_arch = "wasm32"))]
    #[must_use]
    pub(crate) fn pending_matches_policy(&self, rp_id: &str, expected_origin: &str) -> bool {
        self.pending.values().all(|challenge| {
            challenge.rp_id == rp_id && challenge.expected_origin == expected_origin
        })
    }

    #[cfg(not(target_arch = "wasm32"))]
    pub(crate) fn restore(
        pending: Vec<StepUpChallenge>,
        consumed: Vec<(String, String, u64)>,
        expected_rp_id: Option<&str>,
        expected_origin: Option<&str>,
    ) -> Result<Self, StepUpRefusal> {
        let mut store = Self::new();
        for challenge in pending {
            challenge.validate_restored(expected_rp_id, expected_origin)?;
            if store.consumed.contains_key(challenge.challenge_id())
                || store
                    .pending
                    .insert(challenge.challenge_id.clone(), challenge)
                    .is_some()
            {
                return Err(StepUpRefusal::ChallengeCollision);
            }
        }
        for (challenge_id, actor_id, expires_at_ms) in consumed {
            if !is_sha256_hex(&challenge_id)
                || !is_valid_actor_id(&actor_id)
                || store.pending.contains_key(&challenge_id)
                || store
                    .consumed
                    .insert(challenge_id, (actor_id, expires_at_ms))
                    .is_some()
            {
                return Err(StepUpRefusal::ChallengeCollision);
            }
        }
        if store.pending.len() > MAX_PENDING_CHALLENGES
            || store.pending.len().saturating_add(store.consumed.len()) > MAX_CONSUMED_CHALLENGES
        {
            return Err(StepUpRefusal::ChallengeStoreFull);
        }
        let mut per_actor_pending: BTreeMap<&str, usize> = BTreeMap::new();
        let mut per_actor_total: BTreeMap<&str, usize> = BTreeMap::new();
        for challenge in store.pending.values() {
            let pending_count = per_actor_pending
                .entry(challenge.actor_id.as_str())
                .or_insert(0);
            *pending_count = pending_count.saturating_add(1);
            let total_count = per_actor_total
                .entry(challenge.actor_id.as_str())
                .or_insert(0);
            *total_count = total_count.saturating_add(1);
            if *pending_count > MAX_PENDING_CHALLENGES_PER_ACTOR
                || *total_count > MAX_CHALLENGES_PER_ACTOR_WINDOW
            {
                return Err(StepUpRefusal::ChallengeStoreFull);
            }
        }
        for (actor_id, _expires) in store.consumed.values() {
            let total_count = per_actor_total.entry(actor_id.as_str()).or_insert(0);
            *total_count = total_count.saturating_add(1);
            if *total_count > MAX_CHALLENGES_PER_ACTOR_WINDOW {
                return Err(StepUpRefusal::ChallengeStoreFull);
            }
        }
        Ok(store)
    }

    #[cfg(not(target_arch = "wasm32"))]
    pub fn mint_challenge(
        &mut self,
        request: &StepUpChallengeRequest,
        now_ms: u64,
    ) -> Result<StepUpChallenge, StepUpRefusal> {
        let mut nonce = [0_u8; CHALLENGE_NONCE_BYTES];
        crate::actions::v2::entropy(&mut nonce)
            .map_err(|_err| StepUpRefusal::EntropyUnavailable)?;
        self.mint_challenge_with_nonce(nonce, request, now_ms)
    }

    #[cfg(not(target_arch = "wasm32"))]
    pub(crate) fn mint_challenge_with_purpose(
        &mut self,
        purpose: ChallengePurpose,
        request: &StepUpChallengeRequest,
        now_ms: u64,
    ) -> Result<StepUpChallenge, StepUpRefusal> {
        if (purpose == ChallengePurpose::Registration)
            != (request.action_id == WEBAUTHN_CREATE_ACTION)
        {
            return Err(StepUpRefusal::ChallengePurposeMismatch);
        }
        self.mint_challenge(request, now_ms)
    }

    pub fn mint_challenge_with_nonce(
        &mut self,
        nonce: [u8; CHALLENGE_NONCE_BYTES],
        request: &StepUpChallengeRequest,
        now_ms: u64,
    ) -> Result<StepUpChallenge, StepUpRefusal> {
        if nonce == [0_u8; CHALLENGE_NONCE_BYTES] {
            return Err(StepUpRefusal::InvalidNonce);
        }
        if !is_valid_actor_id(&request.actor_id) {
            return Err(StepUpRefusal::InvalidActorId);
        }
        if !is_sha256_hex(&request.proposal_digest) {
            return Err(StepUpRefusal::InvalidProposalDigest);
        }
        if !is_valid_identifier(&request.action_id) {
            return Err(StepUpRefusal::InvalidActionId);
        }
        if !is_valid_rp_id(&request.rp_id) {
            return Err(StepUpRefusal::InvalidRpId);
        }
        if !is_valid_origin_for_rp_id(&request.expected_origin, &request.rp_id) {
            return Err(StepUpRefusal::InvalidOrigin);
        }
        if request.ttl_ms == 0 || request.ttl_ms > MAX_CHALLENGE_TTL_MS {
            return Err(StepUpRefusal::InvalidTtl);
        }
        let expires_at_ms = now_ms
            .checked_add(request.ttl_ms)
            .ok_or(StepUpRefusal::TimestampOverflow)?;

        let _pruned = self.prune_expired(now_ms);
        let actor_pending = self.pending_for_actor(&request.actor_id);
        let actor_consumed = self.consumed_for_actor(&request.actor_id);
        if self.pending.len() >= MAX_PENDING_CHALLENGES
            || self.pending.len().saturating_add(self.consumed.len()) >= MAX_CONSUMED_CHALLENGES
            || actor_pending >= MAX_PENDING_CHALLENGES_PER_ACTOR
            || actor_pending.saturating_add(actor_consumed) >= MAX_CHALLENGES_PER_ACTOR_WINDOW
        {
            return Err(StepUpRefusal::ChallengeStoreFull);
        }

        let challenge_id = derive_challenge_id(&nonce);
        if self.pending.contains_key(&challenge_id) || self.consumed.contains_key(&challenge_id) {
            return Err(StepUpRefusal::ChallengeCollision);
        }

        let purpose = if request.action_id == WEBAUTHN_CREATE_ACTION {
            ChallengePurpose::Registration
        } else {
            ChallengePurpose::StepUp
        };
        let challenge = StepUpChallenge {
            challenge_id: challenge_id.clone(),
            challenge: URL_SAFE_NO_PAD.encode(nonce),
            purpose,
            actor_id: request.actor_id.clone(),
            proposal_digest: request.proposal_digest.clone(),
            action_id: request.action_id.clone(),
            rp_id: request.rp_id.clone(),
            expected_origin: request.expected_origin.clone(),
            issued_at_ms: now_ms,
            expires_at_ms,
        };
        let _replaced = self.pending.insert(challenge_id, challenge.clone());
        Ok(challenge)
    }

    #[must_use]
    pub(crate) fn pending_for_actor(&self, actor_id: &str) -> usize {
        self.pending
            .values()
            .filter(|challenge| challenge.actor_id == actor_id)
            .count()
    }

    #[must_use]
    fn consumed_for_actor(&self, actor_id: &str) -> usize {
        self.consumed
            .values()
            .filter(|(owner, _expires)| owner == actor_id)
            .count()
    }

    #[cfg(not(target_arch = "wasm32"))]
    pub(crate) fn verify_registration(
        &mut self,
        authenticated_actor_id: &str,
        proof: &RegistrationProof<'_>,
        now_ms: u64,
    ) -> Result<u32, StepUpRefusal> {
        if self.consumed.contains_key(proof.challenge_id) {
            return Err(StepUpRefusal::ChallengeUnknownOrConsumed);
        }
        let Some(existing) = self.pending.get(proof.challenge_id) else {
            return Err(StepUpRefusal::ChallengeUnknownOrConsumed);
        };
        if existing.actor_id != authenticated_actor_id {
            return Err(StepUpRefusal::ActorMismatch);
        }
        let Some(challenge) = self.pending.remove(proof.challenge_id) else {
            return Err(StepUpRefusal::ChallengeUnknownOrConsumed);
        };
        let _consumed = self.consumed.insert(
            challenge.challenge_id.clone(),
            (challenge.actor_id.clone(), challenge.expires_at_ms),
        );
        if challenge.purpose != ChallengePurpose::Registration {
            return Err(StepUpRefusal::ChallengePurposeMismatch);
        }
        if challenge.action_id != WEBAUTHN_CREATE_ACTION {
            return Err(StepUpRefusal::ActionMismatch);
        }
        if challenge.rp_id != proof.rp_id {
            return Err(StepUpRefusal::RpIdMismatch);
        }
        if challenge.expected_origin != proof.expected_origin {
            return Err(StepUpRefusal::OriginMismatch);
        }
        if now_ms < challenge.issued_at_ms {
            return Err(StepUpRefusal::ChallengeNotYetValid);
        }
        if now_ms >= challenge.expires_at_ms {
            return Err(StepUpRefusal::ChallengeExpired);
        }
        let client_data_hash = verify_client_data_for_type(
            proof.client_data_json_b64,
            &challenge,
            WEBAUTHN_CREATE_TYPE,
        )?;
        let (auth_data, flags, sign_count) =
            verify_authenticator_data(proof.authenticator_data_b64, &challenge.rp_id)?;
        let attested_key = verify_attested_credential_data(
            &auth_data,
            flags,
            proof.credential_id,
            proof.public_key,
        )?;
        let signature_bytes = decode_bounded_b64(
            proof.proof_signature_b64,
            MAX_SIGNATURE_BYTES,
            StepUpRefusal::MalformedSignature,
        )?;
        let mut signed_payload = Vec::with_capacity(auth_data.len().saturating_add(32));
        signed_payload.extend_from_slice(&auth_data);
        signed_payload.extend_from_slice(&client_data_hash);
        verify_signature(&attested_key, &signed_payload, &signature_bytes)?;
        Ok(sign_count)
    }

    pub fn verify_assertion(
        &mut self,
        authenticated_actor_id: &str,
        expected_proposal_digest: &str,
        expected_action_id: &str,
        credential: &mut RegisteredPasskey,
        assertion: &WebAuthnAssertion,
        now_ms: u64,
    ) -> Result<VerifiedStepUpApproval, StepUpRefusal> {
        if credential.actor_id != authenticated_actor_id {
            return Err(StepUpRefusal::ActorMismatch);
        }
        if credential.credential_id != assertion.credential_id {
            return Err(StepUpRefusal::CredentialMismatch);
        }
        if self.consumed.contains_key(&assertion.challenge_id) {
            return Err(StepUpRefusal::ChallengeUnknownOrConsumed);
        }
        let Some(existing) = self.pending.get(&assertion.challenge_id) else {
            return Err(StepUpRefusal::ChallengeUnknownOrConsumed);
        };
        if existing.actor_id != authenticated_actor_id {
            return Err(StepUpRefusal::ActorMismatch);
        }
        let Some(challenge) = self.pending.remove(&assertion.challenge_id) else {
            return Err(StepUpRefusal::ChallengeUnknownOrConsumed);
        };
        let _consumed = self.consumed.insert(
            challenge.challenge_id.clone(),
            (challenge.actor_id.clone(), challenge.expires_at_ms),
        );

        verify_challenge_binding(
            &challenge,
            credential,
            expected_proposal_digest,
            expected_action_id,
            now_ms,
        )?;
        let client_data_hash = verify_client_data_for_type(
            &assertion.client_data_json_b64,
            &challenge,
            WEBAUTHN_GET_TYPE,
        )?;
        let (auth_data, _flags, sign_count) =
            verify_authenticator_data(&assertion.authenticator_data_b64, &challenge.rp_id)?;

        let signature_bytes = decode_bounded_b64(
            &assertion.signature_b64,
            MAX_SIGNATURE_BYTES,
            StepUpRefusal::MalformedSignature,
        )?;
        let mut signed_payload = Vec::with_capacity(auth_data.len().saturating_add(32));
        signed_payload.extend_from_slice(&auth_data);
        signed_payload.extend_from_slice(&client_data_hash);

        verify_signature(&credential.public_key, &signed_payload, &signature_bytes)?;

        if (credential.sign_count > 0 || sign_count > 0) && sign_count <= credential.sign_count {
            return Err(StepUpRefusal::SignCountRollback {
                stored: credential.sign_count,
                received: sign_count,
            });
        }
        credential.sign_count = sign_count;

        let auth_evidence_digest = compute_evidence_digest(
            &challenge,
            &credential.credential_id,
            &auth_data,
            &client_data_hash,
            &signature_bytes,
            now_ms,
        );

        Ok(VerifiedStepUpApproval {
            actor_id: challenge.actor_id,
            credential_id: credential.credential_id.clone(),
            proposal_digest: challenge.proposal_digest,
            action_id: challenge.action_id,
            verified_at_ms: now_ms,
            sign_count,
            auth_evidence_digest,
        })
    }
}

fn verify_challenge_binding(
    challenge: &StepUpChallenge,
    credential: &RegisteredPasskey,
    expected_proposal_digest: &str,
    expected_action_id: &str,
    now_ms: u64,
) -> Result<(), StepUpRefusal> {
    if challenge.purpose != ChallengePurpose::StepUp {
        return Err(StepUpRefusal::ChallengePurposeMismatch);
    }
    if credential.status == PasskeyStatus::Revoked {
        return Err(StepUpRefusal::CredentialRevoked);
    }
    if now_ms < challenge.issued_at_ms {
        return Err(StepUpRefusal::ChallengeNotYetValid);
    }
    if now_ms >= challenge.expires_at_ms {
        return Err(StepUpRefusal::ChallengeExpired);
    }
    if !constant_time_eq(
        challenge.proposal_digest.as_bytes(),
        expected_proposal_digest.as_bytes(),
    ) {
        return Err(StepUpRefusal::ProposalDigestMismatch);
    }
    if challenge.action_id != expected_action_id {
        return Err(StepUpRefusal::ActionMismatch);
    }
    if credential.rp_id != challenge.rp_id {
        return Err(StepUpRefusal::RpIdMismatch);
    }
    Ok(())
}

fn verify_client_data_for_type(
    client_data_json_b64: &str,
    challenge: &StepUpChallenge,
    expected_type: &str,
) -> Result<[u8; 32], StepUpRefusal> {
    let client_data_bytes = decode_bounded_b64(
        client_data_json_b64,
        MAX_CLIENT_DATA_BYTES,
        StepUpRefusal::MalformedClientData,
    )?;
    let client_data_str = std::str::from_utf8(&client_data_bytes)
        .map_err(|_err| StepUpRefusal::MalformedClientData)?;
    let _verbatim = norn_ir::canonical::parse_json_verbatim(client_data_str)
        .map_err(|_err| StepUpRefusal::MalformedClientData)?;
    let client_data: CollectedClientData =
        serde_json::from_str(client_data_str).map_err(|_err| StepUpRefusal::MalformedClientData)?;

    if client_data.ceremony_type != expected_type {
        return Err(StepUpRefusal::InvalidAssertionType);
    }
    if !constant_time_eq(
        client_data.challenge.as_bytes(),
        challenge.challenge.as_bytes(),
    ) {
        return Err(StepUpRefusal::ChallengeMismatch);
    }
    if client_data.origin != challenge.expected_origin {
        return Err(StepUpRefusal::OriginMismatch);
    }
    if client_data.cross_origin == Some(true) {
        return Err(StepUpRefusal::CrossOriginNotAllowed);
    }
    Ok(Sha256::digest(&client_data_bytes).into())
}

fn verify_authenticator_data(
    authenticator_data_b64: &str,
    rp_id: &str,
) -> Result<(Vec<u8>, u8, u32), StepUpRefusal> {
    let auth_data = decode_bounded_b64(
        authenticator_data_b64,
        MAX_AUTH_DATA_BYTES,
        StepUpRefusal::MalformedAuthenticatorData,
    )?;
    if auth_data.len() < MIN_AUTHENTICATOR_DATA_BYTES {
        return Err(StepUpRefusal::MalformedAuthenticatorData);
    }
    let rp_id_hash = auth_data
        .get(..32)
        .ok_or(StepUpRefusal::MalformedAuthenticatorData)?;
    let flags = *auth_data
        .get(32)
        .ok_or(StepUpRefusal::MalformedAuthenticatorData)?;
    let sign_count_bytes: [u8; 4] = auth_data
        .get(33..37)
        .ok_or(StepUpRefusal::MalformedAuthenticatorData)?
        .try_into()
        .map_err(|_err| StepUpRefusal::MalformedAuthenticatorData)?;
    let sign_count = u32::from_be_bytes(sign_count_bytes);

    let expected_rp_id_hash = Sha256::digest(rp_id.as_bytes());
    if !constant_time_eq(rp_id_hash, expected_rp_id_hash.as_slice()) {
        return Err(StepUpRefusal::RpIdHashMismatch);
    }
    if flags & FLAG_UP == 0 {
        return Err(StepUpRefusal::UserPresenceRequired);
    }
    if flags & FLAG_UV == 0 {
        return Err(StepUpRefusal::UserVerificationRequired);
    }
    Ok((auth_data, flags, sign_count))
}

#[cfg(not(target_arch = "wasm32"))]
struct CborCursor<'a> {
    bytes: &'a [u8],
    pos: usize,
}

#[cfg(not(target_arch = "wasm32"))]
impl<'a> CborCursor<'a> {
    fn read_byte(&mut self) -> Result<u8, StepUpRefusal> {
        let byte = *self
            .bytes
            .get(self.pos)
            .ok_or(StepUpRefusal::MalformedAuthenticatorData)?;
        self.pos = self.pos.saturating_add(1);
        Ok(byte)
    }

    fn read_slice(&mut self, len: usize) -> Result<&'a [u8], StepUpRefusal> {
        let end = self
            .pos
            .checked_add(len)
            .ok_or(StepUpRefusal::MalformedAuthenticatorData)?;
        let slice = self
            .bytes
            .get(self.pos..end)
            .ok_or(StepUpRefusal::MalformedAuthenticatorData)?;
        self.pos = end;
        Ok(slice)
    }

    fn read_head(&mut self) -> Result<(u8, u64), StepUpRefusal> {
        let initial = self.read_byte()?;
        let major = initial >> 5;
        let info = initial & 0x1f;
        let arg = match info {
            0..=23 => u64::from(info),
            24 => {
                let value = u64::from(self.read_byte()?);
                if value < 24 {
                    return Err(StepUpRefusal::MalformedAuthenticatorData);
                }
                value
            }
            25 => {
                let raw: [u8; 2] = self
                    .read_slice(2)?
                    .try_into()
                    .map_err(|_err| StepUpRefusal::MalformedAuthenticatorData)?;
                let value = u64::from(u16::from_be_bytes(raw));
                if value < 256 {
                    return Err(StepUpRefusal::MalformedAuthenticatorData);
                }
                value
            }
            26 => {
                let raw: [u8; 4] = self
                    .read_slice(4)?
                    .try_into()
                    .map_err(|_err| StepUpRefusal::MalformedAuthenticatorData)?;
                let value = u64::from(u32::from_be_bytes(raw));
                if u16::try_from(value).is_ok() {
                    return Err(StepUpRefusal::MalformedAuthenticatorData);
                }
                value
            }
            27 => {
                let raw: [u8; 8] = self
                    .read_slice(8)?
                    .try_into()
                    .map_err(|_err| StepUpRefusal::MalformedAuthenticatorData)?;
                let value = u64::from_be_bytes(raw);
                if u32::try_from(value).is_ok() {
                    return Err(StepUpRefusal::MalformedAuthenticatorData);
                }
                value
            }
            _ => return Err(StepUpRefusal::MalformedAuthenticatorData),
        };
        Ok((major, arg))
    }

    fn read_int(&mut self) -> Result<i64, StepUpRefusal> {
        let (major, arg) = self.read_head()?;
        match major {
            0 => i64::try_from(arg).map_err(|_err| StepUpRefusal::MalformedAuthenticatorData),
            1 => {
                let magnitude =
                    i64::try_from(arg).map_err(|_err| StepUpRefusal::MalformedAuthenticatorData)?;
                (-1_i64)
                    .checked_sub(magnitude)
                    .ok_or(StepUpRefusal::MalformedAuthenticatorData)
            }
            _ => Err(StepUpRefusal::MalformedAuthenticatorData),
        }
    }

    fn read_bstr_32(&mut self) -> Result<[u8; 32], StepUpRefusal> {
        let (major, arg) = self.read_head()?;
        if major != 2 || arg != 32 {
            return Err(StepUpRefusal::MalformedAuthenticatorData);
        }
        self.read_slice(32)?
            .try_into()
            .map_err(|_err| StepUpRefusal::MalformedAuthenticatorData)
    }

    fn skip_item(&mut self, depth: u8) -> Result<(), StepUpRefusal> {
        if depth > MAX_CBOR_EXTENSION_DEPTH {
            return Err(StepUpRefusal::MalformedAuthenticatorData);
        }
        let (major, arg) = self.read_head()?;
        match major {
            0 | 1 => Ok(()),
            2 => {
                let len = usize::try_from(arg)
                    .map_err(|_err| StepUpRefusal::MalformedAuthenticatorData)?;
                let _skipped = self.read_slice(len)?;
                Ok(())
            }
            3 => {
                let len = usize::try_from(arg)
                    .map_err(|_err| StepUpRefusal::MalformedAuthenticatorData)?;
                let skipped = self.read_slice(len)?;
                if std::str::from_utf8(skipped).is_err() {
                    return Err(StepUpRefusal::MalformedAuthenticatorData);
                }
                Ok(())
            }
            4 => {
                let len = usize::try_from(arg)
                    .map_err(|_err| StepUpRefusal::MalformedAuthenticatorData)?;
                for _ in 0..len {
                    self.skip_item(depth.saturating_add(1))?;
                }
                Ok(())
            }
            5 => {
                let len = usize::try_from(arg)
                    .map_err(|_err| StepUpRefusal::MalformedAuthenticatorData)?;
                for _ in 0..len {
                    self.skip_item(depth.saturating_add(1))?;
                    self.skip_item(depth.saturating_add(1))?;
                }
                Ok(())
            }
            6 => self.skip_item(depth.saturating_add(1)),
            7 if matches!(arg, 20..=23) => Ok(()),
            _ => Err(StepUpRefusal::MalformedAuthenticatorData),
        }
    }

    fn skip_extension_map(&mut self) -> Result<(), StepUpRefusal> {
        let (major, arg) = self.read_head()?;
        if major != 5 {
            return Err(StepUpRefusal::MalformedAuthenticatorData);
        }
        let len = usize::try_from(arg).map_err(|_err| StepUpRefusal::MalformedAuthenticatorData)?;
        for _ in 0..len {
            self.skip_item(1)?;
            self.skip_item(1)?;
        }
        Ok(())
    }
}

#[cfg(not(target_arch = "wasm32"))]
fn parse_cose_public_key(cursor: &mut CborCursor<'_>) -> Result<PasskeyPublicKey, StepUpRefusal> {
    let (major, map_len) = cursor.read_head()?;
    if major != 5 || !(4..=5).contains(&map_len) {
        return Err(StepUpRefusal::MalformedAuthenticatorData);
    }
    let mut seen = BTreeSet::new();
    let mut kty = None;
    let mut alg = None;
    let mut crv = None;
    let mut x = None;
    let mut y = None;
    for _ in 0..map_len {
        let key = cursor.read_int()?;
        if !seen.insert(key) {
            return Err(StepUpRefusal::MalformedAuthenticatorData);
        }
        match key {
            1 => kty = Some(cursor.read_int()?),
            3 => alg = Some(cursor.read_int()?),
            -1 => crv = Some(cursor.read_int()?),
            -2 => x = Some(cursor.read_bstr_32()?),
            -3 => y = Some(cursor.read_bstr_32()?),
            _ => return Err(StepUpRefusal::MalformedAuthenticatorData),
        }
    }
    match (kty, alg, crv, x, y) {
        (Some(2), Some(-7), Some(1), Some(x_bytes), Some(y_bytes)) => {
            PasskeyPublicKey::from_es256_xy(&x_bytes, &y_bytes)
        }
        (Some(1), Some(-8), Some(6), Some(x_bytes), None) => {
            PasskeyPublicKey::from_ed25519_bytes(&x_bytes)
        }
        _ => Err(StepUpRefusal::InvalidPublicKey),
    }
}

#[cfg(not(target_arch = "wasm32"))]
fn verify_attested_credential_data(
    auth_data: &[u8],
    flags: u8,
    expected_credential_id: &str,
    expected_public_key: &PasskeyPublicKey,
) -> Result<PasskeyPublicKey, StepUpRefusal> {
    if flags & FLAG_AT == 0 {
        return Err(StepUpRefusal::MalformedAuthenticatorData);
    }
    if auth_data.len() <= ATTESTED_CRED_HEADER_BYTES {
        return Err(StepUpRefusal::MalformedAuthenticatorData);
    }
    let cred_len_bytes: [u8; 2] = auth_data
        .get(53..55)
        .ok_or(StepUpRefusal::MalformedAuthenticatorData)?
        .try_into()
        .map_err(|_err| StepUpRefusal::MalformedAuthenticatorData)?;
    let cred_id_len = usize::from(u16::from_be_bytes(cred_len_bytes));
    if cred_id_len == 0 || cred_id_len > MAX_ATTESTED_CRED_ID_BYTES {
        return Err(StepUpRefusal::MalformedAuthenticatorData);
    }
    let cred_end = ATTESTED_CRED_HEADER_BYTES
        .checked_add(cred_id_len)
        .ok_or(StepUpRefusal::MalformedAuthenticatorData)?;
    let raw_cred_id = auth_data
        .get(ATTESTED_CRED_HEADER_BYTES..cred_end)
        .ok_or(StepUpRefusal::MalformedAuthenticatorData)?;
    let encoded_cred_id = URL_SAFE_NO_PAD.encode(raw_cred_id);
    if !constant_time_eq(
        encoded_cred_id.as_bytes(),
        expected_credential_id.as_bytes(),
    ) {
        return Err(StepUpRefusal::CredentialMismatch);
    }
    let remaining = auth_data
        .get(cred_end..)
        .ok_or(StepUpRefusal::MalformedAuthenticatorData)?;
    let mut cursor = CborCursor {
        bytes: remaining,
        pos: 0,
    };
    let attested_key = parse_cose_public_key(&mut cursor)?;
    if flags & FLAG_ED == 0 {
        if cursor.pos != cursor.bytes.len() {
            return Err(StepUpRefusal::MalformedAuthenticatorData);
        }
    } else {
        cursor.skip_extension_map()?;
        if cursor.pos != cursor.bytes.len() {
            return Err(StepUpRefusal::MalformedAuthenticatorData);
        }
    }
    if attested_key.cose_algorithm() != expected_public_key.cose_algorithm()
        || !constant_time_eq(
            &attested_key.stored_bytes(),
            &expected_public_key.stored_bytes(),
        )
    {
        return Err(StepUpRefusal::InvalidPublicKey);
    }
    Ok(attested_key)
}

fn verify_signature(
    public_key: &PasskeyPublicKey,
    signed_payload: &[u8],
    signature_bytes: &[u8],
) -> Result<(), StepUpRefusal> {
    match public_key {
        PasskeyPublicKey::Es256(verifying_key) => {
            verify_es256(verifying_key, signed_payload, signature_bytes)
        }
        PasskeyPublicKey::Ed25519(verifying_key) => {
            let signature = Ed25519Signature::from_slice(signature_bytes)
                .map_err(|_err| StepUpRefusal::MalformedSignature)?;
            verifying_key
                .verify_strict(signed_payload, &signature)
                .map_err(|_err| StepUpRefusal::InvalidSignature)
        }
    }
}

fn verify_es256(
    verifying_key: &P256VerifyingKey,
    signed_payload: &[u8],
    signature_bytes: &[u8],
) -> Result<(), StepUpRefusal> {
    let mut parsed_any = false;
    if let Ok(der_sig) = P256DerSignature::from_bytes(signature_bytes)
        && let Ok(sig) = P256Signature::try_from(der_sig)
    {
        parsed_any = true;
        if verifying_key.verify(signed_payload, &sig).is_ok() {
            return Ok(());
        }
    }
    if signature_bytes.len() == 64
        && let Ok(sig) = P256Signature::from_slice(signature_bytes)
    {
        parsed_any = true;
        if verifying_key.verify(signed_payload, &sig).is_ok() {
            return Ok(());
        }
    }
    if parsed_any {
        Err(StepUpRefusal::InvalidSignature)
    } else {
        Err(StepUpRefusal::MalformedSignature)
    }
}

fn decode_bounded_b64(
    encoded: &str,
    max_decoded_bytes: usize,
    error: StepUpRefusal,
) -> Result<Vec<u8>, StepUpRefusal> {
    let max_encoded_len = max_decoded_bytes
        .saturating_mul(4)
        .saturating_div(3)
        .saturating_add(4);
    if encoded.is_empty() || encoded.len() > max_encoded_len {
        return Err(error);
    }
    let decoded = URL_SAFE_NO_PAD
        .decode(encoded)
        .map_err(|_err| error.clone())?;
    if decoded.is_empty() || decoded.len() > max_decoded_bytes {
        return Err(error);
    }
    Ok(decoded)
}

fn derive_challenge_id(nonce: &[u8; CHALLENGE_NONCE_BYTES]) -> String {
    let digest = Sha256::new()
        .chain_update(CHALLENGE_ID_DOMAIN)
        .chain_update(nonce)
        .finalize();
    crate::uploads::hex(digest.as_slice())
}

fn update_length_prefixed(hasher: &mut Sha256, bytes: &[u8]) {
    let len = u64::try_from(bytes.len()).unwrap_or(u64::MAX);
    hasher.update(len.to_be_bytes());
    hasher.update(bytes);
}

fn compute_evidence_digest(
    challenge: &StepUpChallenge,
    credential_id: &str,
    auth_data: &[u8],
    client_data_hash: &[u8],
    signature_bytes: &[u8],
    verified_at_ms: u64,
) -> String {
    let mut hasher = Sha256::new();
    hasher.update(EVIDENCE_DIGEST_DOMAIN);
    update_length_prefixed(&mut hasher, challenge.challenge_id.as_bytes());
    update_length_prefixed(&mut hasher, challenge.actor_id.as_bytes());
    update_length_prefixed(&mut hasher, credential_id.as_bytes());
    update_length_prefixed(&mut hasher, challenge.proposal_digest.as_bytes());
    update_length_prefixed(&mut hasher, challenge.action_id.as_bytes());
    update_length_prefixed(&mut hasher, challenge.rp_id.as_bytes());
    update_length_prefixed(&mut hasher, challenge.expected_origin.as_bytes());
    update_length_prefixed(&mut hasher, auth_data);
    update_length_prefixed(&mut hasher, client_data_hash);
    update_length_prefixed(&mut hasher, signature_bytes);
    hasher.update(verified_at_ms.to_be_bytes());
    let digest = hasher.finalize();
    crate::uploads::hex(digest.as_slice())
}

fn is_valid_identifier(value: &str) -> bool {
    !value.is_empty()
        && value.len() <= MAX_IDENTIFIER_LEN
        && value.trim() == value
        && !value.bytes().any(|byte| byte.is_ascii_control())
}

pub(crate) fn is_valid_credential_id(value: &str) -> bool {
    is_valid_identifier(value)
        && value
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'.' | b'_' | b'~'))
}

#[cfg(not(target_arch = "wasm32"))]
pub(crate) fn rp_id_is_valid(rp_id: &str) -> bool {
    is_valid_rp_id(rp_id)
}

#[cfg(not(target_arch = "wasm32"))]
pub(crate) fn origin_matches_rp_id(expected_origin: &str, rp_id: &str) -> bool {
    is_valid_origin_for_rp_id(expected_origin, rp_id)
}

fn is_valid_rp_id(rp_id: &str) -> bool {
    if rp_id.is_empty() || rp_id.len() > MAX_RP_ID_LEN || !rp_id.is_ascii() {
        return false;
    }
    rp_id.split('.').all(|label| {
        let bytes = label.as_bytes();
        let valid_edges = bytes
            .first()
            .is_some_and(|b| b.is_ascii_lowercase() || b.is_ascii_digit())
            && bytes
                .last()
                .is_some_and(|b| b.is_ascii_lowercase() || b.is_ascii_digit());
        !bytes.is_empty()
            && bytes.len() <= 63
            && valid_edges
            && bytes
                .iter()
                .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || *b == b'-')
    })
}

fn is_valid_origin_for_rp_id(expected_origin: &str, rp_id: &str) -> bool {
    if expected_origin.is_empty() || expected_origin.len() > MAX_ORIGIN_LEN {
        return false;
    }
    let Ok(parsed) = url::Url::parse(expected_origin) else {
        return false;
    };
    if parsed.origin().ascii_serialization() != expected_origin {
        return false;
    }
    let Some(url::Host::Domain(host)) = parsed.host() else {
        return false;
    };
    let scheme_ok = match parsed.scheme() {
        "https" => true,
        "http" => host == "localhost" && rp_id == "localhost",
        _ => false,
    };
    if !scheme_ok {
        return false;
    }
    host == rp_id
        || host
            .strip_suffix(rp_id)
            .is_some_and(|prefix| prefix.ends_with('.'))
}
