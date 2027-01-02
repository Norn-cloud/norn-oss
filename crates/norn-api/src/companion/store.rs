use std::collections::{BTreeMap, BTreeSet};

use norn_cell::HostStore;
use norn_cell::engine::SqlEngine;
use serde::{Deserialize, Serialize};
use sha2::{Digest as _, Sha256};

use crate::companion::push::{
    ActorPushStatus, MAX_PASSKEYS_PER_ACTOR, PushRecordRestore, PushRefusal, PushRelayPolicy,
    PushSubscriptionRecord, PushSubscriptionRegistration, PushSubscriptionStore,
    is_valid_push_relay_policy,
};
use crate::companion::webauthn::{
    ChallengePurpose, ChallengeRestore, ChallengeStore, DEFAULT_CHALLENGE_TTL_MS,
    MAX_CHALLENGE_TTL_MS, PASSKEY_ENROLL_ACTION, PASSKEY_REVOKE_ACTION, PasskeyPublicKey,
    PasskeyStatus, RegisteredPasskey, RegistrationProof, StepUpChallenge, StepUpChallengeRequest,
    StepUpRefusal, VerifiedStepUpApproval, WebAuthnAssertion, origin_matches_rp_id, rp_id_is_valid,
};

pub const STORE_SCHEMA_VERSION: &str = "norn.companion.store/1";
const MAX_STORE_BYTES: usize = 8 * 1024 * 1024;
const STORE_DOMAIN: &[u8] = b"norn.companion.store/1\0";
pub(crate) const MAX_REVOKED_PASSKEYS_PER_ACTOR: usize = 16;
const MAX_TOTAL_PASSKEYS: usize = 4096;
const MAX_ENROLLED_ACTORS: usize = 4096;
const MAX_STEP_UP_APPROVALS_PER_ACTOR: usize = 8;
const MAX_TOTAL_STEP_UP_APPROVALS: usize = 2048;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CompanionPolicy {
    rp_id: String,
    expected_origin: String,
    push_relay_policy: PushRelayPolicy,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct StepUpApprovalGrant {
    actor_id: String,
    action_id: String,
    issued_at_ms: u64,
    expires_at_ms: u64,
}

#[derive(Debug, Clone)]
pub struct CompanionStore {
    configured: bool,
    dirty: bool,
    policy: Option<CompanionPolicy>,
    passkeys: BTreeMap<String, RegisteredPasskey>,
    enrolled_actors: BTreeSet<String>,
    revocation_seq: u64,
    challenges: ChallengeStore,
    push: PushSubscriptionStore,
    step_up_approvals: BTreeMap<String, StepUpApprovalGrant>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StoreRefusal {
    Unconfigured,
    PolicyConflict,
    Io,
    Corrupt,
    TooLarge,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct StoreEnvelope {
    schema_version: String,
    payload: StorePayload,
    sha256: String,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct StorePayload {
    policy: Option<StoredPolicy>,
    passkeys: Vec<StoredPasskey>,
    enrolled_actors: Vec<String>,
    revocation_seq: u64,
    pending_challenges: Vec<StoredChallenge>,
    consumed_challenges: Vec<StoredConsumed>,
    push_actors: Vec<StoredActor>,
    device_generations: Vec<StoredGeneration>,
    subscriptions: Vec<StoredSubscription>,
    step_up_approvals: Vec<StoredStepUpApproval>,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct StoredPolicy {
    rp_id: String,
    expected_origin: String,
    push_relay: String,
    push_allowlist: Vec<String>,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct StoredPasskey {
    credential_id: String,
    actor_id: String,
    rp_id: String,
    algorithm: i32,
    public_key_hex: String,
    sign_count: u32,
    revoked: bool,
    revoked_seq: u64,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct StoredChallenge {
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

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct StoredConsumed {
    challenge_id: String,
    actor_id: String,
    expires_at_ms: u64,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct StoredActor {
    actor_id: String,
    epoch: u64,
    suspended: bool,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct StoredGeneration {
    actor_id: String,
    device_id: String,
    generation: u64,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct StoredSubscription {
    actor_id: String,
    device_id: String,
    endpoint: String,
    p256dh_hex: String,
    auth_hex: String,
    revocation_epoch: u64,
    device_generation: u64,
    registered_at_ms: u64,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct StoredStepUpApproval {
    token: String,
    actor_id: String,
    action_id: String,
    issued_at_ms: u64,
    expires_at_ms: u64,
}

impl CompanionPolicy {
    pub fn new(
        rp_id: impl Into<String>,
        expected_origin: impl Into<String>,
        push_relay_policy: PushRelayPolicy,
    ) -> Result<Self, StoreRefusal> {
        let rp_id = rp_id.into();
        let expected_origin = expected_origin.into();
        if !rp_id_is_valid(&rp_id)
            || !origin_matches_rp_id(&expected_origin, &rp_id)
            || !is_valid_push_relay_policy(&push_relay_policy)
        {
            return Err(StoreRefusal::Unconfigured);
        }
        Ok(Self {
            rp_id,
            expected_origin,
            push_relay_policy,
        })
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
    pub const fn push_relay_policy(&self) -> &PushRelayPolicy {
        &self.push_relay_policy
    }
}

impl CompanionStore {
    #[must_use]
    pub fn in_memory() -> Self {
        Self::empty(true)
    }

    #[must_use]
    pub fn unconfigured() -> Self {
        Self::empty(false)
    }

    fn empty(configured: bool) -> Self {
        Self {
            configured,
            dirty: false,
            policy: None,
            passkeys: BTreeMap::new(),
            enrolled_actors: BTreeSet::new(),
            revocation_seq: 0,
            challenges: ChallengeStore::new(),
            push: PushSubscriptionStore::new(PushRelayPolicy::Disabled),
            step_up_approvals: BTreeMap::new(),
        }
    }

    pub fn load_from_store<E: SqlEngine>(store: &HostStore<E>) -> Result<Self, StoreRefusal> {
        if store.world() != norn_kernel::World::Main {
            return Ok(Self::unconfigured());
        }
        let Some(envelope) = store
            .read_companion_envelope()
            .map_err(|_err| StoreRefusal::Io)?
        else {
            return Ok(Self::unconfigured());
        };
        if envelope.len() > MAX_STORE_BYTES {
            return Err(StoreRefusal::TooLarge);
        }
        Self::decode_envelope(envelope.as_bytes())
    }

    fn decode_envelope(bytes: &[u8]) -> Result<Self, StoreRefusal> {
        let envelope: StoreEnvelope =
            serde_json::from_slice(bytes).map_err(|_err| StoreRefusal::Corrupt)?;
        if envelope.schema_version != STORE_SCHEMA_VERSION {
            return Err(StoreRefusal::Corrupt);
        }
        let payload_bytes = norn_ir::canonical::canonical_json_exact_of(&envelope.payload)
            .map_err(|_err| StoreRefusal::Corrupt)?;
        let digest = checksum(&payload_bytes);
        if !crate::companion::constant_time_eq(digest.as_bytes(), envelope.sha256.as_bytes()) {
            return Err(StoreRefusal::Corrupt);
        }
        Self::from_payload(envelope.payload)
    }

    fn from_payload(payload: StorePayload) -> Result<Self, StoreRefusal> {
        let policy = match payload.policy {
            Some(stored) => Some(decode_policy(stored)?),
            None => None,
        };
        let enrolled_actors = restore_enrolled_actors(payload.enrolled_actors)?;
        let passkeys = restore_passkeys(
            payload.passkeys,
            policy.as_ref(),
            &enrolled_actors,
            payload.revocation_seq,
        )?;
        let pending = payload
            .pending_challenges
            .into_iter()
            .map(|stored| {
                StepUpChallenge::restore(ChallengeRestore {
                    challenge_id: stored.challenge_id,
                    challenge: stored.challenge,
                    purpose: stored.purpose,
                    actor_id: stored.actor_id,
                    proposal_digest: stored.proposal_digest,
                    action_id: stored.action_id,
                    rp_id: stored.rp_id,
                    expected_origin: stored.expected_origin,
                    issued_at_ms: stored.issued_at_ms,
                    expires_at_ms: stored.expires_at_ms,
                })
            })
            .collect();
        let consumed = payload
            .consumed_challenges
            .into_iter()
            .map(|stored| (stored.challenge_id, stored.actor_id, stored.expires_at_ms))
            .collect();
        let actors = payload
            .push_actors
            .into_iter()
            .map(|stored| {
                let status = if stored.suspended {
                    ActorPushStatus::Suspended {
                        epoch: stored.epoch,
                    }
                } else {
                    ActorPushStatus::Active {
                        epoch: stored.epoch,
                    }
                };
                (stored.actor_id, status)
            })
            .collect();
        let generations = payload
            .device_generations
            .into_iter()
            .map(|stored| (stored.actor_id, stored.device_id, stored.generation))
            .collect();
        let subscriptions = restore_subscriptions(payload.subscriptions)?;
        let step_up_approvals = restore_step_up_approvals(payload.step_up_approvals)?;
        let push_policy = policy.as_ref().map_or(PushRelayPolicy::Disabled, |item| {
            item.push_relay_policy.clone()
        });
        let expected_rp = policy.as_ref().map(CompanionPolicy::rp_id);
        let expected_origin = policy.as_ref().map(CompanionPolicy::expected_origin);
        let challenges = ChallengeStore::restore(pending, consumed, expected_rp, expected_origin)
            .map_err(|_err| StoreRefusal::Corrupt)?;
        let push = PushSubscriptionStore::restore(push_policy, actors, generations, subscriptions)
            .map_err(|_err| StoreRefusal::Corrupt)?;
        Ok(Self {
            configured: policy.is_some(),
            dirty: false,
            policy,
            passkeys,
            enrolled_actors,
            revocation_seq: payload.revocation_seq,
            challenges,
            push,
            step_up_approvals,
        })
    }

    #[must_use]
    pub fn configured(&self) -> bool {
        self.configured && self.policy.is_some()
    }

    #[must_use]
    pub const fn is_dirty(&self) -> bool {
        self.dirty
    }

    pub const fn clear_dirty(&mut self) {
        self.dirty = false;
    }

    #[must_use]
    pub fn policy(&self) -> Option<&CompanionPolicy> {
        self.policy.as_ref()
    }

    pub fn apply_policy(&mut self, policy: CompanionPolicy) -> Result<(), StoreRefusal> {
        if !self.passkeys.is_empty() {
            if self
                .passkeys
                .values()
                .any(|passkey| passkey.rp_id() != policy.rp_id())
            {
                return Err(StoreRefusal::PolicyConflict);
            }
            if self.policy.as_ref().is_some_and(|current| {
                current.rp_id() != policy.rp_id()
                    || current.expected_origin() != policy.expected_origin()
            }) {
                return Err(StoreRefusal::PolicyConflict);
            }
        }
        if !self
            .challenges
            .pending_matches_policy(policy.rp_id(), policy.expected_origin())
        {
            return Err(StoreRefusal::PolicyConflict);
        }
        self.push.set_policy(policy.push_relay_policy.clone());
        self.policy = Some(policy);
        self.configured = true;
        self.dirty = true;
        Ok(())
    }

    pub fn save_to_store<E: SqlEngine>(&self, store: &HostStore<E>) -> Result<(), StoreRefusal> {
        if !self.configured() {
            return Err(StoreRefusal::Unconfigured);
        }
        let bytes = self.encode_envelope()?;
        store
            .write_companion_envelope(&bytes)
            .map_err(|_err| StoreRefusal::Io)
    }

    fn encode_envelope(&self) -> Result<String, StoreRefusal> {
        let payload = self.payload();
        let payload_bytes = norn_ir::canonical::canonical_json_exact_of(&payload)
            .map_err(|_err| StoreRefusal::Io)?;
        let envelope = StoreEnvelope {
            schema_version: STORE_SCHEMA_VERSION.to_owned(),
            payload,
            sha256: checksum(&payload_bytes),
        };
        let bytes = norn_ir::canonical::canonical_json_exact_of(&envelope)
            .map_err(|_err| StoreRefusal::Io)?;
        if bytes.len() > MAX_STORE_BYTES {
            return Err(StoreRefusal::TooLarge);
        }
        String::from_utf8(bytes).map_err(|_err| StoreRefusal::Io)
    }

    #[cfg(test)]
    pub(crate) fn encode_envelope_for_test(&self) -> Result<String, StoreRefusal> {
        self.encode_envelope()
    }

    #[cfg(test)]
    pub(crate) fn decode_envelope_for_test(bytes: &[u8]) -> Result<Self, StoreRefusal> {
        Self::decode_envelope(bytes)
    }

    fn payload(&self) -> StorePayload {
        let (actors, generations, subscriptions) = self.push.snapshot();
        StorePayload {
            policy: self.policy.as_ref().map(encode_policy),
            passkeys: self
                .passkeys
                .values()
                .map(|passkey| StoredPasskey {
                    credential_id: passkey.credential_id().to_owned(),
                    actor_id: passkey.actor_id().to_owned(),
                    rp_id: passkey.rp_id().to_owned(),
                    algorithm: passkey.public_key().cose_algorithm(),
                    public_key_hex: crate::uploads::hex(&passkey.public_key().stored_bytes()),
                    sign_count: passkey.sign_count(),
                    revoked: passkey.status() == PasskeyStatus::Revoked,
                    revoked_seq: passkey.revoked_seq(),
                })
                .collect(),
            enrolled_actors: self.enrolled_actors.iter().cloned().collect(),
            revocation_seq: self.revocation_seq,
            pending_challenges: self
                .challenges
                .pending_snapshot()
                .into_iter()
                .map(|challenge| StoredChallenge {
                    challenge_id: challenge.challenge_id().to_owned(),
                    challenge: challenge.challenge().to_owned(),
                    purpose: challenge.purpose(),
                    actor_id: challenge.actor_id().to_owned(),
                    proposal_digest: challenge.proposal_digest().to_owned(),
                    action_id: challenge.action_id().to_owned(),
                    rp_id: challenge.rp_id().to_owned(),
                    expected_origin: challenge.expected_origin().to_owned(),
                    issued_at_ms: challenge.issued_at_ms(),
                    expires_at_ms: challenge.expires_at_ms(),
                })
                .collect(),
            consumed_challenges: self
                .challenges
                .consumed_snapshot()
                .into_iter()
                .map(|(challenge_id, actor_id, expires_at_ms)| StoredConsumed {
                    challenge_id,
                    actor_id,
                    expires_at_ms,
                })
                .collect(),
            push_actors: actors
                .into_iter()
                .map(|(actor_id, status)| StoredActor {
                    actor_id,
                    epoch: status.epoch(),
                    suspended: matches!(status, ActorPushStatus::Suspended { .. }),
                })
                .collect(),
            device_generations: generations
                .into_iter()
                .map(|(actor_id, device_id, generation)| StoredGeneration {
                    actor_id,
                    device_id,
                    generation,
                })
                .collect(),
            subscriptions: subscriptions
                .into_iter()
                .map(|record| StoredSubscription {
                    actor_id: record.actor_id().to_owned(),
                    device_id: record.device_id().to_owned(),
                    endpoint: record.endpoint().to_owned(),
                    p256dh_hex: crate::uploads::hex(record.p256dh_sec1()),
                    auth_hex: crate::uploads::hex(record.auth_secret()),
                    revocation_epoch: record.revocation_epoch(),
                    device_generation: record.device_generation(),
                    registered_at_ms: record.registered_at_ms(),
                })
                .collect(),
            step_up_approvals: self
                .step_up_approvals
                .iter()
                .map(|(token, grant)| StoredStepUpApproval {
                    token: token.clone(),
                    actor_id: grant.actor_id.clone(),
                    action_id: grant.action_id.clone(),
                    issued_at_ms: grant.issued_at_ms,
                    expires_at_ms: grant.expires_at_ms,
                })
                .collect(),
        }
    }

    #[must_use]
    pub fn passkey(&self, credential_id: &str) -> Option<&RegisteredPasskey> {
        self.passkeys.get(credential_id)
    }

    #[must_use]
    pub fn has_passkey(&self, credential_id: &str) -> bool {
        self.passkeys.contains_key(credential_id)
    }

    #[must_use]
    pub fn has_ever_enrolled(&self, actor_id: &str) -> bool {
        self.enrolled_actors.contains(actor_id) || self.passkey_count(actor_id) > 0
    }

    #[must_use]
    pub fn active_passkey_count(&self, actor_id: &str) -> usize {
        self.passkeys
            .values()
            .filter(|passkey| {
                passkey.actor_id() == actor_id && passkey.status() == PasskeyStatus::Active
            })
            .count()
    }

    #[must_use]
    pub fn revoked_passkey_count(&self, actor_id: &str) -> usize {
        self.passkeys
            .values()
            .filter(|passkey| {
                passkey.actor_id() == actor_id && passkey.status() == PasskeyStatus::Revoked
            })
            .count()
    }

    #[must_use]
    pub fn passkey_count(&self, actor_id: &str) -> usize {
        self.passkeys
            .values()
            .filter(|passkey| passkey.actor_id() == actor_id)
            .count()
    }

    #[must_use]
    pub(crate) fn can_insert_passkey(&self, actor_id: &str) -> bool {
        self.active_passkey_count(actor_id) < MAX_PASSKEYS_PER_ACTOR
            && self.passkeys.len() < MAX_TOTAL_PASSKEYS
            && (self.enrolled_actors.contains(actor_id)
                || self.enrolled_actors.len() < MAX_ENROLLED_ACTORS)
    }

    pub fn insert_passkey(&mut self, passkey: RegisteredPasskey) -> Result<(), StoreRefusal> {
        if self.passkeys.contains_key(passkey.credential_id()) {
            return Err(StoreRefusal::Corrupt);
        }
        if !self.can_insert_passkey(passkey.actor_id()) {
            return Err(StoreRefusal::TooLarge);
        }
        let _enrolled = self.enrolled_actors.insert(passkey.actor_id().to_owned());
        let _replaced = self
            .passkeys
            .insert(passkey.credential_id().to_owned(), passkey);
        self.dirty = true;
        Ok(())
    }

    pub fn revoke_passkey(&mut self, credential_id: &str) -> bool {
        let Some(passkey) = self.passkeys.get_mut(credential_id) else {
            return false;
        };
        if passkey.status() == PasskeyStatus::Revoked {
            return false;
        }
        self.revocation_seq = self.revocation_seq.saturating_add(1);
        let actor_id = passkey.actor_id().to_owned();
        passkey.revoke_with_seq(self.revocation_seq);
        let _enrolled = self.enrolled_actors.insert(actor_id.clone());
        self.prune_revoked_passkeys(&actor_id);
        self.dirty = true;
        true
    }

    fn prune_revoked_passkeys(&mut self, actor_id: &str) {
        while self.revoked_passkey_count(actor_id) > MAX_REVOKED_PASSKEYS_PER_ACTOR {
            let oldest = self
                .passkeys
                .values()
                .filter(|passkey| {
                    passkey.actor_id() == actor_id && passkey.status() == PasskeyStatus::Revoked
                })
                .min_by(|left, right| {
                    left.revoked_seq()
                        .cmp(&right.revoked_seq())
                        .then_with(|| left.credential_id().cmp(right.credential_id()))
                })
                .map(|passkey| passkey.credential_id().to_owned());
            let Some(credential_id) = oldest else {
                break;
            };
            let _removed = self.passkeys.remove(&credential_id);
        }
    }

    #[must_use]
    pub fn challenges(&self) -> &ChallengeStore {
        &self.challenges
    }

    pub(crate) fn mint_challenge_with_purpose(
        &mut self,
        purpose: ChallengePurpose,
        request: &StepUpChallengeRequest,
        now_ms: u64,
    ) -> Result<StepUpChallenge, StepUpRefusal> {
        let before = (
            self.challenges.pending_len(),
            self.challenges.consumed_len(),
        );
        let result = self
            .challenges
            .mint_challenge_with_purpose(purpose, request, now_ms);
        let after = (
            self.challenges.pending_len(),
            self.challenges.consumed_len(),
        );
        if result.is_ok() || after != before {
            self.dirty = true;
        }
        result
    }

    pub(crate) fn verify_registration(
        &mut self,
        authenticated_actor_id: &str,
        proof: &RegistrationProof<'_>,
        now_ms: u64,
    ) -> Result<u32, StepUpRefusal> {
        let before = (
            self.challenges.pending_len(),
            self.challenges.consumed_len(),
        );
        let result = self
            .challenges
            .verify_registration(authenticated_actor_id, proof, now_ms);
        let after = (
            self.challenges.pending_len(),
            self.challenges.consumed_len(),
        );
        if after != before {
            self.dirty = true;
        }
        result
    }

    pub(crate) fn consume_step_up_approval(
        &mut self,
        actor_id: &str,
        action_id: &str,
        token: &str,
        now_ms: u64,
    ) -> bool {
        self.prune_expired_approvals(now_ms);
        let valid = self.step_up_approvals.get(token).is_some_and(|grant| {
            grant.actor_id == actor_id
                && grant.action_id == action_id
                && now_ms >= grant.issued_at_ms
                && now_ms < grant.expires_at_ms
        });
        if valid {
            let _removed = self.step_up_approvals.remove(token);
            self.dirty = true;
        }
        valid
    }

    fn prune_expired_approvals(&mut self, now_ms: u64) {
        let before = self.step_up_approvals.len();
        self.step_up_approvals
            .retain(|_token, grant| grant.expires_at_ms > now_ms);
        if self.step_up_approvals.len() != before {
            self.dirty = true;
        }
    }

    fn record_step_up_approval(
        &mut self,
        token: &str,
        actor_id: &str,
        action_id: &str,
        now_ms: u64,
    ) {
        self.prune_expired_approvals(now_ms);
        while self
            .step_up_approvals
            .values()
            .filter(|grant| grant.actor_id == actor_id)
            .count()
            >= MAX_STEP_UP_APPROVALS_PER_ACTOR
        {
            let oldest = self
                .step_up_approvals
                .iter()
                .filter(|(_tok, grant)| grant.actor_id == actor_id)
                .min_by(|(left_tok, left), (right_tok, right)| {
                    left.expires_at_ms
                        .cmp(&right.expires_at_ms)
                        .then_with(|| left_tok.cmp(right_tok))
                })
                .map(|(tok, _grant)| tok.clone());
            let Some(oldest_token) = oldest else {
                break;
            };
            let _removed = self.step_up_approvals.remove(&oldest_token);
        }
        while self.step_up_approvals.len() >= MAX_TOTAL_STEP_UP_APPROVALS {
            let oldest = self
                .step_up_approvals
                .iter()
                .min_by(|(left_tok, left), (right_tok, right)| {
                    left.expires_at_ms
                        .cmp(&right.expires_at_ms)
                        .then_with(|| left_tok.cmp(right_tok))
                })
                .map(|(tok, _grant)| tok.clone());
            let Some(oldest_token) = oldest else {
                break;
            };
            let _removed = self.step_up_approvals.remove(&oldest_token);
        }
        let expires_at_ms = now_ms.saturating_add(DEFAULT_CHALLENGE_TTL_MS);
        let _replaced = self.step_up_approvals.insert(
            token.to_owned(),
            StepUpApprovalGrant {
                actor_id: actor_id.to_owned(),
                action_id: action_id.to_owned(),
                issued_at_ms: now_ms,
                expires_at_ms,
            },
        );
        self.dirty = true;
    }

    pub fn verify_assertion(
        &mut self,
        authenticated_actor_id: &str,
        expected_proposal_digest: &str,
        expected_action_id: &str,
        credential_id: &str,
        assertion: &WebAuthnAssertion,
        now_ms: u64,
    ) -> Result<VerifiedStepUpApproval, StepUpRefusal> {
        let Some(credential) = self.passkeys.get_mut(credential_id) else {
            return Err(StepUpRefusal::CredentialMismatch);
        };
        let before = (
            self.challenges.pending_len(),
            self.challenges.consumed_len(),
        );
        let result = self.challenges.verify_assertion(
            authenticated_actor_id,
            expected_proposal_digest,
            expected_action_id,
            credential,
            assertion,
            now_ms,
        );
        let after = (
            self.challenges.pending_len(),
            self.challenges.consumed_len(),
        );
        if after != before {
            self.dirty = true;
        }
        if let Ok(approval) = &result {
            self.dirty = true;
            if matches!(
                approval.action_id(),
                PASSKEY_ENROLL_ACTION | PASSKEY_REVOKE_ACTION
            ) {
                self.record_step_up_approval(
                    approval.auth_evidence_digest(),
                    approval.actor_id(),
                    approval.action_id(),
                    now_ms,
                );
            }
        }
        result
    }

    pub(crate) fn register_push(
        &mut self,
        authenticated_actor_id: &str,
        registration: &PushSubscriptionRegistration,
        now_ms: u64,
    ) -> Result<PushSubscriptionRecord, PushRefusal> {
        let record = self
            .push
            .register(authenticated_actor_id, registration, now_ms)?;
        self.dirty = true;
        Ok(record)
    }

    pub(crate) fn revoke_push_device(&mut self, actor_id: &str, device_id: &str) -> bool {
        let changed = self.push.revoke_device(actor_id, device_id);
        if changed {
            self.dirty = true;
        }
        changed
    }

    #[must_use]
    pub const fn push(&self) -> &PushSubscriptionStore {
        &self.push
    }
}

fn restore_enrolled_actors(stored: Vec<String>) -> Result<BTreeSet<String>, StoreRefusal> {
    if stored.len() > MAX_ENROLLED_ACTORS {
        return Err(StoreRefusal::Corrupt);
    }
    let mut actors = BTreeSet::new();
    for actor_id in stored {
        if !crate::companion::is_valid_actor_id(&actor_id) || !actors.insert(actor_id) {
            return Err(StoreRefusal::Corrupt);
        }
    }
    Ok(actors)
}

fn restore_passkeys(
    stored: Vec<StoredPasskey>,
    policy: Option<&CompanionPolicy>,
    enrolled_actors: &BTreeSet<String>,
    revocation_seq: u64,
) -> Result<BTreeMap<String, RegisteredPasskey>, StoreRefusal> {
    if stored.len() > MAX_TOTAL_PASSKEYS {
        return Err(StoreRefusal::Corrupt);
    }
    let mut passkeys = BTreeMap::new();
    let mut active_counts: BTreeMap<String, usize> = BTreeMap::new();
    let mut revoked_counts: BTreeMap<String, usize> = BTreeMap::new();
    for item in stored {
        let key_bytes = decode_hex(&item.public_key_hex).ok_or(StoreRefusal::Corrupt)?;
        let public_key = PasskeyPublicKey::from_stored(item.algorithm, &key_bytes)
            .map_err(|_err| StoreRefusal::Corrupt)?;
        if let Some(policy) = policy
            && item.rp_id != policy.rp_id()
        {
            return Err(StoreRefusal::Corrupt);
        }
        if !enrolled_actors.contains(&item.actor_id) {
            return Err(StoreRefusal::Corrupt);
        }
        if item.revoked && item.revoked_seq > revocation_seq {
            return Err(StoreRefusal::Corrupt);
        }
        let status = if item.revoked {
            let count = revoked_counts.entry(item.actor_id.clone()).or_insert(0);
            *count = count.saturating_add(1);
            if *count > MAX_REVOKED_PASSKEYS_PER_ACTOR {
                return Err(StoreRefusal::Corrupt);
            }
            PasskeyStatus::Revoked
        } else {
            let count = active_counts.entry(item.actor_id.clone()).or_insert(0);
            *count = count.saturating_add(1);
            if *count > MAX_PASSKEYS_PER_ACTOR {
                return Err(StoreRefusal::Corrupt);
            }
            PasskeyStatus::Active
        };
        let passkey = RegisteredPasskey::restore(
            item.credential_id.clone(),
            item.actor_id,
            item.rp_id,
            public_key,
            item.sign_count,
            status,
            item.revoked_seq,
        )
        .map_err(|_err| StoreRefusal::Corrupt)?;
        if passkeys.insert(item.credential_id, passkey).is_some() {
            return Err(StoreRefusal::Corrupt);
        }
    }
    Ok(passkeys)
}

fn restore_subscriptions(
    stored: Vec<StoredSubscription>,
) -> Result<Vec<PushSubscriptionRecord>, StoreRefusal> {
    let mut subscriptions = Vec::new();
    for item in stored {
        let p256dh = decode_hex_array::<65>(&item.p256dh_hex).ok_or(StoreRefusal::Corrupt)?;
        let auth = decode_hex_array::<16>(&item.auth_hex).ok_or(StoreRefusal::Corrupt)?;
        subscriptions.push(
            PushSubscriptionRecord::restore(PushRecordRestore {
                actor_id: item.actor_id,
                device_id: item.device_id,
                endpoint: item.endpoint,
                p256dh_sec1: p256dh,
                auth_secret: auth,
                revocation_epoch: item.revocation_epoch,
                device_generation: item.device_generation,
                registered_at_ms: item.registered_at_ms,
            })
            .map_err(|_err| StoreRefusal::Corrupt)?,
        );
    }
    Ok(subscriptions)
}

fn restore_step_up_approvals(
    stored: Vec<StoredStepUpApproval>,
) -> Result<BTreeMap<String, StepUpApprovalGrant>, StoreRefusal> {
    if stored.len() > MAX_TOTAL_STEP_UP_APPROVALS {
        return Err(StoreRefusal::Corrupt);
    }
    let mut approvals = BTreeMap::new();
    let mut per_actor: BTreeMap<String, usize> = BTreeMap::new();
    for item in stored {
        if !crate::companion::is_sha256_hex(&item.token)
            || !crate::companion::is_valid_actor_id(&item.actor_id)
            || !matches!(
                item.action_id.as_str(),
                PASSKEY_ENROLL_ACTION | PASSKEY_REVOKE_ACTION
            )
            || item.expires_at_ms <= item.issued_at_ms
            || item.expires_at_ms.saturating_sub(item.issued_at_ms) > MAX_CHALLENGE_TTL_MS
        {
            return Err(StoreRefusal::Corrupt);
        }
        let count = per_actor.entry(item.actor_id.clone()).or_insert(0);
        *count = count.saturating_add(1);
        if *count > MAX_STEP_UP_APPROVALS_PER_ACTOR {
            return Err(StoreRefusal::Corrupt);
        }
        let grant = StepUpApprovalGrant {
            actor_id: item.actor_id,
            action_id: item.action_id,
            issued_at_ms: item.issued_at_ms,
            expires_at_ms: item.expires_at_ms,
        };
        if approvals.insert(item.token, grant).is_some() {
            return Err(StoreRefusal::Corrupt);
        }
    }
    Ok(approvals)
}

fn decode_policy(stored: StoredPolicy) -> Result<CompanionPolicy, StoreRefusal> {
    let push_relay_policy = match stored.push_relay.as_str() {
        "disabled" if stored.push_allowlist.is_empty() => PushRelayPolicy::Disabled,
        "allow_public_https" if stored.push_allowlist.is_empty() => {
            PushRelayPolicy::AllowPublicHttps
        }
        "allowlisted" if !stored.push_allowlist.is_empty() => {
            let unique: BTreeSet<String> = stored.push_allowlist.iter().cloned().collect();
            if unique.len() != stored.push_allowlist.len() {
                return Err(StoreRefusal::Corrupt);
            }
            PushRelayPolicy::AllowlistedHosts(unique)
        }
        _ => return Err(StoreRefusal::Corrupt),
    };
    CompanionPolicy::new(stored.rp_id, stored.expected_origin, push_relay_policy)
        .map_err(|_err| StoreRefusal::Corrupt)
}

fn encode_policy(policy: &CompanionPolicy) -> StoredPolicy {
    match policy.push_relay_policy() {
        PushRelayPolicy::Disabled => StoredPolicy {
            rp_id: policy.rp_id().to_owned(),
            expected_origin: policy.expected_origin().to_owned(),
            push_relay: "disabled".to_owned(),
            push_allowlist: Vec::new(),
        },
        PushRelayPolicy::AllowPublicHttps => StoredPolicy {
            rp_id: policy.rp_id().to_owned(),
            expected_origin: policy.expected_origin().to_owned(),
            push_relay: "allow_public_https".to_owned(),
            push_allowlist: Vec::new(),
        },
        PushRelayPolicy::AllowlistedHosts(hosts) => StoredPolicy {
            rp_id: policy.rp_id().to_owned(),
            expected_origin: policy.expected_origin().to_owned(),
            push_relay: "allowlisted".to_owned(),
            push_allowlist: hosts.iter().cloned().collect(),
        },
    }
}

fn checksum(payload_bytes: &[u8]) -> String {
    let digest = Sha256::new()
        .chain_update(STORE_DOMAIN)
        .chain_update(payload_bytes)
        .finalize();
    crate::uploads::hex(digest.as_slice())
}

fn decode_hex(value: &str) -> Option<Vec<u8>> {
    if !value.len().is_multiple_of(2) || !value.bytes().all(|byte| byte.is_ascii_hexdigit()) {
        return None;
    }
    let mut out = Vec::with_capacity(value.len().checked_div(2).unwrap_or(0));
    let bytes = value.as_bytes();
    let mut index = 0;
    while index < bytes.len() {
        let hi = hex_nibble(*bytes.get(index)?)?;
        let lo = hex_nibble(*bytes.get(index.saturating_add(1))?)?;
        out.push((hi << 4) | lo);
        index = index.saturating_add(2);
    }
    Some(out)
}

fn decode_hex_array<const N: usize>(value: &str) -> Option<[u8; N]> {
    decode_hex(value)?.try_into().ok()
}

fn hex_nibble(byte: u8) -> Option<u8> {
    match byte {
        b'0'..=b'9' => Some(byte.saturating_sub(b'0')),
        b'a'..=b'f' => Some(byte.saturating_sub(b'a').saturating_add(10)),
        b'A'..=b'F' => Some(byte.saturating_sub(b'A').saturating_add(10)),
        _ => None,
    }
}
