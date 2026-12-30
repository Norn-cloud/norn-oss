#![deny(clippy::default_numeric_fallback)]

use subtle::ConstantTimeEq as _;
use transparency_sha2::{Digest as _, Sha256};

use crate::migration_core::{BackfillState, CutoverTarget, DigestWords};

pub use crate::migration_core::{
    MigrationCutoverDecision, MigrationRefusalReason, ObservedSlot, PropertySlot, RowEval,
    SchemaEncoding,
};

const PLAN_DIGEST_DOMAIN: &[u8] = b"norn.resumable-migration.plan/3\0";
const CHECKPOINT_HMAC_DOMAIN: &[u8] = b"norn.resumable-migration.checkpoint.hmac/v1\0";
#[cfg(test)]
const CHECKPOINT_HEADER_BYTES: usize = 104_usize;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ResumableMigrationError {
    InvalidSchemaTransition,
    InvalidStep,
    InvalidCheckpoint,
    Refused(MigrationRefusalReason),
}

fn update_schema_digest(hasher: &mut Sha256, schema: &[PropertySlot]) {
    let count = u64::try_from(schema.len()).unwrap_or(u64::MAX);
    hasher.update(count.to_be_bytes());
    for slot in schema {
        hasher.update(slot.permanent_id.to_be_bytes());
        let encoding_tag = match slot.encoding {
            SchemaEncoding::Integer => 0_u8,
            SchemaEncoding::Boolean => 1_u8,
            SchemaEncoding::Text => 2_u8,
            SchemaEncoding::Json => 3_u8,
            SchemaEncoding::Decimal => 4_u8,
        };
        hasher.update([
            encoding_tag,
            u8::from(slot.nullable),
            u8::from(slot.has_default),
        ]);
    }
}

fn compute_plan_digest(
    epoch: u64,
    total_keys: u64,
    store_id: [u8; 32],
    law_set_digest: [u8; 32],
    previous_schema: &[PropertySlot],
    candidate_schema: &[PropertySlot],
) -> [u8; 32] {
    let mut hasher = Sha256::new();
    hasher.update(PLAN_DIGEST_DOMAIN);
    hasher.update(store_id);
    hasher.update(epoch.to_be_bytes());
    hasher.update(total_keys.to_be_bytes());
    hasher.update(law_set_digest);
    update_schema_digest(&mut hasher, previous_schema);
    update_schema_digest(&mut hasher, candidate_schema);
    hasher.finalize().into()
}

fn update_key_list_digest(hasher: &mut Sha256, keys: &[u64]) {
    let count = u64::try_from(keys.len()).unwrap_or(u64::MAX);
    hasher.update(count.to_be_bytes());
    for &key in keys {
        hasher.update(key.to_be_bytes());
    }
}

fn hmac_sha256_checkpoint(
    store_mac_key: &[u8; 32],
    state: &BackfillState,
    plan_digest: [u8; 32],
) -> [u8; 32] {
    let mut ipad = [0x36_u8; 64];
    let mut opad = [0x5c_u8; 64];
    for (index, &byte) in store_mac_key.iter().enumerate() {
        if let Some(slot) = ipad.get_mut(index) {
            *slot ^= byte;
        }
        if let Some(slot) = opad.get_mut(index) {
            *slot ^= byte;
        }
    }
    let mut inner = Sha256::new();
    inner.update(ipad);
    inner.update(CHECKPOINT_HMAC_DOMAIN);
    inner.update(plan_digest);
    inner.update(state.epoch.to_be_bytes());
    inner.update(state.total_keys.to_be_bytes());
    inner.update(state.next_key_index.to_be_bytes());
    inner.update(state.evaluated_count.to_be_bytes());
    inner.update(state.store_rev.to_be_bytes());
    update_key_list_digest(&mut inner, &state.dirty_keys);
    update_key_list_digest(&mut inner, &state.violated_keys);
    let inner_digest = inner.finalize();

    let mut outer = Sha256::new();
    outer.update(opad);
    outer.update(inner_digest);
    outer.finalize().into()
}

const fn digest_to_words(bytes: [u8; 32]) -> DigestWords {
    let [
        a0,
        a1,
        a2,
        a3,
        a4,
        a5,
        a6,
        a7,
        b0,
        b1,
        b2,
        b3,
        b4,
        b5,
        b6,
        b7,
        c0,
        c1,
        c2,
        c3,
        c4,
        c5,
        c6,
        c7,
        d0,
        d1,
        d2,
        d3,
        d4,
        d5,
        d6,
        d7,
    ] = bytes;
    DigestWords {
        words: (
            u64::from_be_bytes([a0, a1, a2, a3, a4, a5, a6, a7]),
            u64::from_be_bytes([b0, b1, b2, b3, b4, b5, b6, b7]),
            u64::from_be_bytes([c0, c1, c2, c3, c4, c5, c6, c7]),
            u64::from_be_bytes([d0, d1, d2, d3, d4, d5, d6, d7]),
        ),
    }
}

#[cfg(test)]
fn read_u64_be(rest: &mut &[u8]) -> Option<u64> {
    let (chunk, tail) = rest.split_first_chunk::<8_usize>()?;
    *rest = tail;
    Some(u64::from_be_bytes(*chunk))
}

#[cfg(test)]
fn read_bytes32(rest: &mut &[u8]) -> Option<[u8; 32]> {
    let (chunk, tail) = rest.split_first_chunk::<32_usize>()?;
    *rest = tail;
    Some(*chunk)
}

#[cfg(test)]
fn read_key_list(rest: &mut &[u8]) -> Option<Vec<u64>> {
    let count_u64 = read_u64_be(rest)?;
    let count = usize::try_from(count_u64).ok()?;
    let byte_len = count.checked_mul(8_usize)?;
    if rest.len() < byte_len {
        return None;
    }
    let mut keys = Vec::with_capacity(count);
    for _ in 0_usize..count {
        keys.push(read_u64_be(rest)?);
    }
    Some(keys)
}

#[doc = r"```compile_fail,E0451
use norn_cell::resumable_migration::DurableMigrationCheckpoint;
fn forge() -> DurableMigrationCheckpoint {
    DurableMigrationCheckpoint {
        next_key_index: 0,
        total_keys: 0,
        evaluated_count: 0,
        store_rev: 0,
        epoch: 1,
        plan_digest: [0_u8; 32],
        dirty_keys: Vec::new(),
        violated_keys: Vec::new(),
        tag: [0_u8; 32],
    }
}
```"]
#[doc = r"```compile_fail,E0616
use norn_cell::resumable_migration::DurableMigrationCheckpoint;
fn tamper(mut checkpoint: DurableMigrationCheckpoint) {
    checkpoint.next_key_index = 99;
}
```"]
#[doc = r"```compile_fail,E0599
use norn_cell::resumable_migration::DurableMigrationCheckpoint;
fn no_clone(checkpoint: DurableMigrationCheckpoint) {
    let _ = checkpoint.clone();
}
```"]
#[derive(Debug, PartialEq, Eq)]
#[must_use]
pub struct DurableMigrationCheckpoint {
    next_key_index: u64,
    total_keys: u64,
    evaluated_count: u64,
    store_rev: u64,
    epoch: u64,
    plan_digest: [u8; 32],
    dirty_keys: Vec<u64>,
    violated_keys: Vec<u64>,
    tag: [u8; 32],
}

impl DurableMigrationCheckpoint {
    #[cfg(test)]
    #[must_use]
    pub(crate) fn encode_mac_bytes(&self) -> Vec<u8> {
        let dirty_bytes = self.dirty_keys.len().saturating_mul(8_usize);
        let violated_bytes = self.violated_keys.len().saturating_mul(8_usize);
        let capacity = CHECKPOINT_HEADER_BYTES
            .saturating_add(16_usize)
            .saturating_add(dirty_bytes)
            .saturating_add(violated_bytes);
        let mut out = Vec::with_capacity(capacity);
        out.extend_from_slice(&self.plan_digest);
        out.extend_from_slice(&self.epoch.to_be_bytes());
        out.extend_from_slice(&self.total_keys.to_be_bytes());
        out.extend_from_slice(&self.next_key_index.to_be_bytes());
        out.extend_from_slice(&self.evaluated_count.to_be_bytes());
        out.extend_from_slice(&self.store_rev.to_be_bytes());
        let dirty_len = u64::try_from(self.dirty_keys.len()).unwrap_or(u64::MAX);
        out.extend_from_slice(&dirty_len.to_be_bytes());
        for &key in &self.dirty_keys {
            out.extend_from_slice(&key.to_be_bytes());
        }
        let violated_len = u64::try_from(self.violated_keys.len()).unwrap_or(u64::MAX);
        out.extend_from_slice(&violated_len.to_be_bytes());
        for &key in &self.violated_keys {
            out.extend_from_slice(&key.to_be_bytes());
        }
        out.extend_from_slice(&self.tag);
        out
    }

    #[cfg(test)]
    pub(crate) fn decode_mac_bytes(
        plan: &VerifiedMigrationPlan,
        store_mac_key: &[u8; 32],
        bytes: &[u8],
    ) -> Result<Self, ResumableMigrationError> {
        let mut rest = bytes;
        let plan_digest =
            read_bytes32(&mut rest).ok_or(ResumableMigrationError::InvalidCheckpoint)?;
        let epoch = read_u64_be(&mut rest).ok_or(ResumableMigrationError::InvalidCheckpoint)?;
        let total_keys =
            read_u64_be(&mut rest).ok_or(ResumableMigrationError::InvalidCheckpoint)?;
        let next_key_index =
            read_u64_be(&mut rest).ok_or(ResumableMigrationError::InvalidCheckpoint)?;
        let evaluated_count =
            read_u64_be(&mut rest).ok_or(ResumableMigrationError::InvalidCheckpoint)?;
        let store_rev = read_u64_be(&mut rest).ok_or(ResumableMigrationError::InvalidCheckpoint)?;
        let dirty_keys =
            read_key_list(&mut rest).ok_or(ResumableMigrationError::InvalidCheckpoint)?;
        let violated_keys =
            read_key_list(&mut rest).ok_or(ResumableMigrationError::InvalidCheckpoint)?;
        let tag = read_bytes32(&mut rest).ok_or(ResumableMigrationError::InvalidCheckpoint)?;
        if !rest.is_empty() || plan_digest != plan.plan_digest {
            return Err(ResumableMigrationError::InvalidCheckpoint);
        }
        let state = BackfillState {
            next_key_index,
            total_keys,
            evaluated_count,
            store_rev,
            epoch,
            plan_digest: digest_to_words(plan_digest),
            dirty_keys,
            violated_keys,
        };
        let expected_tag = hmac_sha256_checkpoint(store_mac_key, &state, plan_digest);
        if !bool::from(tag.ct_eq(&expected_tag))
            || !crate::migration_core::validate_durable_checkpoint(
                &state,
                plan.epoch,
                plan.total_keys,
                digest_to_words(plan.plan_digest),
            )
        {
            return Err(ResumableMigrationError::InvalidCheckpoint);
        }
        Ok(Self {
            next_key_index: state.next_key_index,
            total_keys: state.total_keys,
            evaluated_count: state.evaluated_count,
            store_rev: state.store_rev,
            epoch: state.epoch,
            plan_digest,
            dirty_keys: state.dirty_keys,
            violated_keys: state.violated_keys,
            tag,
        })
    }

    #[must_use]
    pub const fn next_key_index(&self) -> u64 {
        self.next_key_index
    }

    #[must_use]
    pub const fn total_keys(&self) -> u64 {
        self.total_keys
    }

    #[must_use]
    pub const fn evaluated_count(&self) -> u64 {
        self.evaluated_count
    }

    #[must_use]
    pub const fn store_rev(&self) -> u64 {
        self.store_rev
    }

    #[must_use]
    pub const fn epoch(&self) -> u64 {
        self.epoch
    }

    #[must_use]
    pub const fn plan_digest(&self) -> [u8; 32] {
        self.plan_digest
    }

    #[must_use]
    pub fn dirty_keys(&self) -> &[u64] {
        &self.dirty_keys
    }

    #[must_use]
    pub fn violated_keys(&self) -> &[u64] {
        &self.violated_keys
    }
}

#[doc = r"```compile_fail,E0451
use norn_cell::resumable_migration::VerifiedMigrationPlan;
fn forge() -> VerifiedMigrationPlan {
    VerifiedMigrationPlan {
        previous_schema: Vec::new(),
        candidate_schema: Vec::new(),
        total_keys: 0,
        epoch: 1,
        store_id: [0_u8; 32],
        law_set_digest: [0_u8; 32],
        plan_digest: [0_u8; 32],
    }
}
```"]
#[derive(Debug, Clone, PartialEq, Eq)]
#[must_use]
pub struct VerifiedMigrationPlan {
    previous_schema: Vec<PropertySlot>,
    candidate_schema: Vec<PropertySlot>,
    total_keys: u64,
    epoch: u64,
    store_id: [u8; 32],
    law_set_digest: [u8; 32],
    plan_digest: [u8; 32],
}

impl VerifiedMigrationPlan {
    pub fn verify(
        previous_schema: Vec<PropertySlot>,
        candidate_schema: Vec<PropertySlot>,
        total_keys: u64,
        epoch: u64,
        store_id: [u8; 32],
        law_set_digest: [u8; 32],
    ) -> Result<Self, ResumableMigrationError> {
        if !crate::migration_core::schema_transition_valid(
            &previous_schema,
            &candidate_schema,
            total_keys,
        ) {
            return Err(ResumableMigrationError::InvalidSchemaTransition);
        }
        let plan_digest = compute_plan_digest(
            epoch,
            total_keys,
            store_id,
            law_set_digest,
            &previous_schema,
            &candidate_schema,
        );
        Ok(Self {
            previous_schema,
            candidate_schema,
            total_keys,
            epoch,
            store_id,
            law_set_digest,
            plan_digest,
        })
    }

    pub fn begin(&self, initial_store_rev: u64) -> VerifiedChunkStep {
        let state = BackfillState {
            next_key_index: 0_u64,
            total_keys: self.total_keys,
            evaluated_count: 0_u64,
            store_rev: initial_store_rev,
            epoch: self.epoch,
            plan_digest: digest_to_words(self.plan_digest),
            dirty_keys: Vec::new(),
            violated_keys: Vec::new(),
        };
        VerifiedChunkStep {
            state,
            plan_digest: self.plan_digest,
        }
    }

    #[must_use]
    pub const fn total_keys(&self) -> u64 {
        self.total_keys
    }

    #[must_use]
    pub const fn epoch(&self) -> u64 {
        self.epoch
    }

    #[must_use]
    pub const fn store_id(&self) -> [u8; 32] {
        self.store_id
    }

    #[must_use]
    pub const fn law_set_digest(&self) -> [u8; 32] {
        self.law_set_digest
    }

    #[must_use]
    pub const fn plan_digest(&self) -> [u8; 32] {
        self.plan_digest
    }

    #[must_use]
    pub fn previous_schema(&self) -> &[PropertySlot] {
        &self.previous_schema
    }

    #[must_use]
    pub fn candidate_schema(&self) -> &[PropertySlot] {
        &self.candidate_schema
    }

    const fn target(&self, current_store_rev: u64) -> CutoverTarget {
        CutoverTarget {
            expected_epoch: self.epoch,
            expected_total_keys: self.total_keys,
            expected_plan_digest: digest_to_words(self.plan_digest),
            current_store_rev,
        }
    }
}

#[doc = r"```compile_fail,E0451
use norn_cell::resumable_migration::VerifiedChunkStep;
fn missing<T>() -> T { unreachable!() }
fn forge() -> VerifiedChunkStep {
    VerifiedChunkStep {
        state: missing(),
        plan_digest: [0_u8; 32],
    }
}
```"]
#[doc = r"```compile_fail,E0599
use norn_cell::resumable_migration::VerifiedChunkStep;
fn no_clone(step: VerifiedChunkStep) {
    let _ = step.clone();
}
```"]
#[derive(Debug, PartialEq, Eq)]
#[must_use]
pub struct VerifiedChunkStep {
    state: BackfillState,
    plan_digest: [u8; 32],
}

impl VerifiedChunkStep {
    pub fn resume_from_durable_checkpoint(
        plan: &VerifiedMigrationPlan,
        store_mac_key: &[u8; 32],
        checkpoint: DurableMigrationCheckpoint,
        missed_writes: &[(u64, u64)],
    ) -> Result<Self, ResumableMigrationError> {
        let mut state = BackfillState {
            next_key_index: checkpoint.next_key_index,
            total_keys: checkpoint.total_keys,
            evaluated_count: checkpoint.evaluated_count,
            store_rev: checkpoint.store_rev,
            epoch: checkpoint.epoch,
            plan_digest: digest_to_words(checkpoint.plan_digest),
            dirty_keys: checkpoint.dirty_keys,
            violated_keys: checkpoint.violated_keys,
        };
        let expected_tag = hmac_sha256_checkpoint(store_mac_key, &state, checkpoint.plan_digest);
        if checkpoint.plan_digest != plan.plan_digest
            || !bool::from(checkpoint.tag.ct_eq(&expected_tag))
            || !crate::migration_core::validate_durable_checkpoint(
                &state,
                plan.epoch,
                plan.total_keys,
                digest_to_words(plan.plan_digest),
            )
        {
            return Err(ResumableMigrationError::InvalidCheckpoint);
        }
        for &(key_index, new_store_rev) in missed_writes {
            state = crate::migration_core::record_live_write(state, key_index, new_store_rev)
                .ok_or(ResumableMigrationError::InvalidStep)?;
        }
        Ok(Self {
            state,
            plan_digest: plan.plan_digest,
        })
    }

    pub fn scan_chunk_rows(
        self,
        plan: &VerifiedMigrationPlan,
        rows: &[RowEval],
    ) -> Result<Self, ResumableMigrationError> {
        if self.plan_digest != plan.plan_digest {
            return Err(ResumableMigrationError::Refused(
                MigrationRefusalReason::PlanDigestMismatch,
            ));
        }
        let state =
            crate::migration_core::scan_chunk_rows(self.state, &plan.candidate_schema, rows)
                .ok_or(ResumableMigrationError::InvalidStep)?;
        Ok(Self {
            state,
            plan_digest: self.plan_digest,
        })
    }

    pub fn scan_chunk_batch(
        self,
        plan: &VerifiedMigrationPlan,
        chunks: &[Vec<RowEval>],
    ) -> Result<Self, ResumableMigrationError> {
        if self.plan_digest != plan.plan_digest {
            return Err(ResumableMigrationError::Refused(
                MigrationRefusalReason::PlanDigestMismatch,
            ));
        }
        let state =
            crate::migration_core::scan_chunk_sequence(self.state, &plan.candidate_schema, chunks)
                .ok_or(ResumableMigrationError::InvalidStep)?;
        Ok(Self {
            state,
            plan_digest: self.plan_digest,
        })
    }

    pub fn record_live_write(
        self,
        key_index: u64,
        new_store_rev: u64,
    ) -> Result<Self, ResumableMigrationError> {
        let state = crate::migration_core::record_live_write(self.state, key_index, new_store_rev)
            .ok_or(ResumableMigrationError::InvalidStep)?;
        Ok(Self {
            state,
            plan_digest: self.plan_digest,
        })
    }

    pub fn drain_dirty_row(
        self,
        plan: &VerifiedMigrationPlan,
        eval: &RowEval,
    ) -> Result<Self, ResumableMigrationError> {
        if self.plan_digest != plan.plan_digest {
            return Err(ResumableMigrationError::Refused(
                MigrationRefusalReason::PlanDigestMismatch,
            ));
        }
        let state =
            crate::migration_core::drain_dirty_row(self.state, &plan.candidate_schema, eval)
                .ok_or(ResumableMigrationError::InvalidStep)?;
        Ok(Self {
            state,
            plan_digest: self.plan_digest,
        })
    }

    pub fn checkpoint(&self, store_mac_key: &[u8; 32]) -> DurableMigrationCheckpoint {
        let tag = hmac_sha256_checkpoint(store_mac_key, &self.state, self.plan_digest);
        DurableMigrationCheckpoint {
            next_key_index: self.state.next_key_index,
            total_keys: self.state.total_keys,
            evaluated_count: self.state.evaluated_count,
            store_rev: self.state.store_rev,
            epoch: self.state.epoch,
            plan_digest: self.plan_digest,
            dirty_keys: self.state.dirty_keys.clone(),
            violated_keys: self.state.violated_keys.clone(),
            tag,
        }
    }

    pub fn seal_completion(
        self,
        plan: &VerifiedMigrationPlan,
    ) -> Result<CompletedBackfillSeal, ResumableMigrationError> {
        if self.state.epoch != plan.epoch {
            return Err(ResumableMigrationError::Refused(
                MigrationRefusalReason::EpochMismatch,
            ));
        }
        if self.plan_digest != plan.plan_digest
            || !crate::migration_core::same_digest(
                self.state.plan_digest,
                digest_to_words(plan.plan_digest),
            )
        {
            return Err(ResumableMigrationError::Refused(
                MigrationRefusalReason::PlanDigestMismatch,
            ));
        }
        if self.state.total_keys != plan.total_keys {
            return Err(ResumableMigrationError::Refused(
                MigrationRefusalReason::TotalKeysMismatch,
            ));
        }
        if self.state.next_key_index != plan.total_keys {
            return Err(ResumableMigrationError::Refused(
                MigrationRefusalReason::BackfillIncomplete,
            ));
        }
        if !self.state.dirty_keys.is_empty() {
            return Err(ResumableMigrationError::Refused(
                MigrationRefusalReason::DirtyKeysPending,
            ));
        }
        let sealed_at_rev = self.state.store_rev;
        Ok(CompletedBackfillSeal {
            state: self.state,
            plan_digest: self.plan_digest,
            sealed_at_rev,
        })
    }

    #[must_use]
    pub const fn next_key_index(&self) -> u64 {
        self.state.next_key_index
    }

    #[must_use]
    pub const fn total_keys(&self) -> u64 {
        self.state.total_keys
    }

    #[must_use]
    pub const fn evaluated_count(&self) -> u64 {
        self.state.evaluated_count
    }

    #[must_use]
    pub const fn store_rev(&self) -> u64 {
        self.state.store_rev
    }

    #[must_use]
    pub fn dirty_keys(&self) -> &[u64] {
        &self.state.dirty_keys
    }

    #[must_use]
    pub fn violated_keys(&self) -> &[u64] {
        &self.state.violated_keys
    }
}

#[doc = r"```compile_fail,E0451
use norn_cell::resumable_migration::CompletedBackfillSeal;
fn missing<T>() -> T { unreachable!() }
fn forge() -> CompletedBackfillSeal {
    CompletedBackfillSeal {
        state: missing(),
        plan_digest: [0_u8; 32],
        sealed_at_rev: 0,
    }
}
```"]
#[doc = r"```compile_fail,E0599
use norn_cell::resumable_migration::CompletedBackfillSeal;
fn no_clone(seal: CompletedBackfillSeal) {
    let _ = seal.clone();
}
```"]
#[derive(Debug, PartialEq, Eq)]
#[must_use]
pub struct CompletedBackfillSeal {
    state: BackfillState,
    plan_digest: [u8; 32],
    sealed_at_rev: u64,
}

impl CompletedBackfillSeal {
    pub fn admit_cutover(
        self,
        plan: &VerifiedMigrationPlan,
        current_store_rev: u64,
    ) -> Result<AdmittedSchemaCutover, ResumableMigrationError> {
        if self.plan_digest != plan.plan_digest {
            return Err(ResumableMigrationError::Refused(
                MigrationRefusalReason::PlanDigestMismatch,
            ));
        }
        if self.state.total_keys != plan.total_keys {
            return Err(ResumableMigrationError::Refused(
                MigrationRefusalReason::TotalKeysMismatch,
            ));
        }
        let decision = crate::migration_core::decide_migration_cutover(
            &self.state,
            self.sealed_at_rev,
            plan.target(current_store_rev),
            &plan.previous_schema,
            &plan.candidate_schema,
        );
        match decision {
            MigrationCutoverDecision::Admitted => Ok(AdmittedSchemaCutover {
                total_keys: plan.total_keys,
                evaluated_count: self.state.evaluated_count,
                epoch: plan.epoch,
                plan_digest: plan.plan_digest,
                admitted_at_rev: current_store_rev,
            }),
            MigrationCutoverDecision::Refused(reason) => {
                Err(ResumableMigrationError::Refused(reason))
            }
        }
    }

    #[must_use]
    pub const fn sealed_at_rev(&self) -> u64 {
        self.sealed_at_rev
    }

    #[must_use]
    pub const fn plan_digest(&self) -> [u8; 32] {
        self.plan_digest
    }

    #[must_use]
    pub fn violated_keys(&self) -> &[u64] {
        &self.state.violated_keys
    }
}

#[doc = r"```compile_fail,E0451
use norn_cell::resumable_migration::AdmittedSchemaCutover;
fn forge() -> AdmittedSchemaCutover {
    AdmittedSchemaCutover {
        total_keys: 0,
        evaluated_count: 0,
        epoch: 1,
        plan_digest: [0_u8; 32],
        admitted_at_rev: 0,
    }
}
```"]
#[doc = r"```compile_fail,E0616
use norn_cell::resumable_migration::AdmittedSchemaCutover;
fn tamper(mut cutover: AdmittedSchemaCutover) {
    cutover.epoch = 99;
}
```"]
#[doc = r"```compile_fail,E0599
use norn_cell::resumable_migration::AdmittedSchemaCutover;
fn no_clone(cutover: AdmittedSchemaCutover) {
    let _ = cutover.clone();
}
```"]
#[derive(Debug, PartialEq, Eq)]
#[must_use]
pub struct AdmittedSchemaCutover {
    total_keys: u64,
    evaluated_count: u64,
    epoch: u64,
    plan_digest: [u8; 32],
    admitted_at_rev: u64,
}

impl AdmittedSchemaCutover {
    #[must_use]
    pub const fn total_keys(&self) -> u64 {
        self.total_keys
    }

    #[must_use]
    pub const fn evaluated_count(&self) -> u64 {
        self.evaluated_count
    }

    #[must_use]
    pub const fn epoch(&self) -> u64 {
        self.epoch
    }

    #[must_use]
    pub const fn plan_digest(&self) -> [u8; 32] {
        self.plan_digest
    }

    #[must_use]
    pub const fn admitted_at_rev(&self) -> u64 {
        self.admitted_at_rev
    }
}

#[cfg(test)]
mod tests {
    use transparency_sha2::{Digest as _, Sha256};

    use super::{
        CHECKPOINT_HMAC_DOMAIN, DurableMigrationCheckpoint, MigrationRefusalReason, ObservedSlot,
        PropertySlot, ResumableMigrationError, RowEval, SchemaEncoding, VerifiedChunkStep,
        VerifiedMigrationPlan,
    };

    const STORE_ID_A: [u8; 32] = [0xA1_u8; 32];
    const STORE_ID_B: [u8; 32] = [0xB2_u8; 32];
    const MAC_KEY_A: [u8; 32] = [0x5A_u8; 32];
    const MAC_KEY_B: [u8; 32] = [0x6B_u8; 32];
    const LAW_DIGEST_A: [u8; 32] = [0x11_u8; 32];
    const LAW_DIGEST_B: [u8; 32] = [0x22_u8; 32];

    fn base_schema() -> Vec<PropertySlot> {
        vec![
            PropertySlot {
                permanent_id: 101_u64,
                encoding: SchemaEncoding::Integer,
                nullable: false,
                has_default: false,
            },
            PropertySlot {
                permanent_id: 102_u64,
                encoding: SchemaEncoding::Text,
                nullable: true,
                has_default: false,
            },
        ]
    }

    fn evolved_schema() -> Vec<PropertySlot> {
        vec![
            PropertySlot {
                permanent_id: 101_u64,
                encoding: SchemaEncoding::Integer,
                nullable: false,
                has_default: false,
            },
            PropertySlot {
                permanent_id: 102_u64,
                encoding: SchemaEncoding::Text,
                nullable: false,
                has_default: false,
            },
            PropertySlot {
                permanent_id: 103_u64,
                encoding: SchemaEncoding::Boolean,
                nullable: false,
                has_default: true,
            },
        ]
    }

    fn valid_row(key_index: u64, observed_rev: u64) -> RowEval {
        RowEval {
            key_index,
            observed_rev,
            observed_slots: vec![
                ObservedSlot {
                    permanent_id: 101_u64,
                    encoding: SchemaEncoding::Integer,
                    present: true,
                },
                ObservedSlot {
                    permanent_id: 102_u64,
                    encoding: SchemaEncoding::Text,
                    present: true,
                },
            ],
        }
    }

    fn missing_required_row(key_index: u64, observed_rev: u64) -> RowEval {
        RowEval {
            key_index,
            observed_rev,
            observed_slots: vec![
                ObservedSlot {
                    permanent_id: 101_u64,
                    encoding: SchemaEncoding::Integer,
                    present: true,
                },
                ObservedSlot {
                    permanent_id: 102_u64,
                    encoding: SchemaEncoding::Text,
                    present: false,
                },
            ],
        }
    }

    fn valid_chunk(start: u64, len: u64, observed_rev: u64) -> Vec<RowEval> {
        let end = start.saturating_add(len);
        (start..end)
            .map(|key_index| valid_row(key_index, observed_rev))
            .collect()
    }

    #[test]
    fn standalone_engine_evaluates_25000_typed_rows_before_stage3_store_wiring() {
        let plan = VerifiedMigrationPlan::verify(
            base_schema(),
            evolved_schema(),
            25_000_u64,
            4_u64,
            STORE_ID_A,
            LAW_DIGEST_A,
        )
        .unwrap();
        let mut chunks = Vec::with_capacity(25_usize);
        let mut start = 0_u64;
        for _ in 0_usize..25_usize {
            chunks.push(valid_chunk(start, 1_000_u64, 10_u64));
            start = start.saturating_add(1_000_u64);
        }
        let step = plan.begin(10_u64).scan_chunk_batch(&plan, &chunks).unwrap();
        assert_eq!(step.next_key_index(), 25_000_u64);
        assert_eq!(step.evaluated_count(), 25_000_u64);
        assert_eq!(step.dirty_keys(), <&[u64]>::default());
        assert_eq!(step.violated_keys(), <&[u64]>::default());

        let seal = step.seal_completion(&plan).unwrap();
        let admitted = seal.admit_cutover(&plan, 10_u64).unwrap();
        assert_eq!(admitted.total_keys(), 25_000_u64);
        assert_eq!(admitted.evaluated_count(), 25_000_u64);
        assert_eq!(admitted.epoch(), 4_u64);
        assert_eq!(admitted.plan_digest(), plan.plan_digest());
        assert_eq!(admitted.admitted_at_rev(), 10_u64);
    }

    #[test]
    fn hmac_checkpoint_roundtrip_replays_contiguous_writes_and_rejects_gaps() {
        let plan = VerifiedMigrationPlan::verify(
            base_schema(),
            evolved_schema(),
            10_u64,
            9_u64,
            STORE_ID_A,
            LAW_DIGEST_A,
        )
        .unwrap();
        let step = plan
            .begin(1_u64)
            .scan_chunk_rows(&plan, &valid_chunk(0_u64, 4_u64, 1_u64))
            .unwrap();
        let encoded = step.checkpoint(&MAC_KEY_A).encode_mac_bytes();
        drop(step);

        let mut tampered = encoded.clone();
        tampered[0] ^= 0xFF_u8;
        assert_eq!(
            DurableMigrationCheckpoint::decode_mac_bytes(&plan, &MAC_KEY_A, &tampered),
            Err(ResumableMigrationError::InvalidCheckpoint)
        );

        let gap_ckpt =
            DurableMigrationCheckpoint::decode_mac_bytes(&plan, &MAC_KEY_A, &encoded).unwrap();
        assert_eq!(
            VerifiedChunkStep::resume_from_durable_checkpoint(
                &plan,
                &MAC_KEY_A,
                gap_ckpt,
                &[(1_u64, 3_u64)],
            ),
            Err(ResumableMigrationError::InvalidStep)
        );

        let ckpt =
            DurableMigrationCheckpoint::decode_mac_bytes(&plan, &MAC_KEY_A, &encoded).unwrap();
        let resumed = VerifiedChunkStep::resume_from_durable_checkpoint(
            &plan,
            &MAC_KEY_A,
            ckpt,
            &[(1_u64, 2_u64), (7_u64, 3_u64)],
        )
        .unwrap();
        assert_eq!(resumed.store_rev(), 3_u64);
        assert_eq!(resumed.dirty_keys(), &[1_u64]);

        let finished = resumed
            .scan_chunk_rows(&plan, &valid_chunk(4_u64, 6_u64, 3_u64))
            .unwrap()
            .drain_dirty_row(&plan, &valid_row(1_u64, 3_u64))
            .unwrap();
        let admitted = finished
            .seal_completion(&plan)
            .unwrap()
            .admit_cutover(&plan, 3_u64)
            .unwrap();
        assert_eq!(admitted.evaluated_count(), 11_u64);
    }

    #[test]
    fn cross_store_checkpoint_swap_and_unkeyed_sha256_forgery_are_rejected() {
        let plan_a = VerifiedMigrationPlan::verify(
            base_schema(),
            evolved_schema(),
            10_u64,
            9_u64,
            STORE_ID_A,
            LAW_DIGEST_A,
        )
        .unwrap();
        let plan_b = VerifiedMigrationPlan::verify(
            base_schema(),
            evolved_schema(),
            10_u64,
            9_u64,
            STORE_ID_B,
            LAW_DIGEST_A,
        )
        .unwrap();
        assert_eq!(plan_a.store_id(), STORE_ID_A);
        assert_ne!(plan_a.plan_digest(), plan_b.plan_digest());

        let step = plan_a
            .begin(1_u64)
            .scan_chunk_rows(&plan_a, &valid_chunk(0_u64, 4_u64, 1_u64))
            .unwrap();
        let encoded = step.checkpoint(&MAC_KEY_A).encode_mac_bytes();

        assert_eq!(
            DurableMigrationCheckpoint::decode_mac_bytes(&plan_b, &MAC_KEY_A, &encoded),
            Err(ResumableMigrationError::InvalidCheckpoint)
        );
        assert_eq!(
            DurableMigrationCheckpoint::decode_mac_bytes(&plan_a, &MAC_KEY_B, &encoded),
            Err(ResumableMigrationError::InvalidCheckpoint)
        );
        let ckpt_a = step.checkpoint(&MAC_KEY_A);
        assert_eq!(
            VerifiedChunkStep::resume_from_durable_checkpoint(&plan_a, &MAC_KEY_B, ckpt_a, &[]),
            Err(ResumableMigrationError::InvalidCheckpoint)
        );

        let payload_len = encoded.len().saturating_sub(32_usize);
        let mut forged = encoded[..payload_len].to_vec();
        let mut unkeyed = Sha256::new();
        unkeyed.update(CHECKPOINT_HMAC_DOMAIN);
        unkeyed.update(&forged);
        let unkeyed_tag: [u8; 32] = unkeyed.finalize().into();
        forged.extend_from_slice(&unkeyed_tag);
        assert_eq!(
            DurableMigrationCheckpoint::decode_mac_bytes(&plan_a, &MAC_KEY_A, &forged),
            Err(ResumableMigrationError::InvalidCheckpoint)
        );
    }

    #[test]
    fn schema_violation_is_computed_from_slots_and_cleared_on_fresh_dirty_repair() {
        let plan = VerifiedMigrationPlan::verify(
            base_schema(),
            evolved_schema(),
            6_u64,
            3_u64,
            STORE_ID_A,
            LAW_DIGEST_A,
        )
        .unwrap();
        let mut first = valid_chunk(0_u64, 3_u64, 1_u64);
        first[2] = missing_required_row(2_u64, 1_u64);

        let mut step = plan.begin(1_u64).scan_chunk_rows(&plan, &first).unwrap();
        assert_eq!(step.violated_keys(), &[2_u64]);

        step = step.record_live_write(2_u64, 2_u64).unwrap();
        let encoded = step.checkpoint(&MAC_KEY_A).encode_mac_bytes();

        let stale_scan_ckpt =
            DurableMigrationCheckpoint::decode_mac_bytes(&plan, &MAC_KEY_A, &encoded).unwrap();
        let stale_scan = VerifiedChunkStep::resume_from_durable_checkpoint(
            &plan,
            &MAC_KEY_A,
            stale_scan_ckpt,
            &[],
        )
        .unwrap()
        .scan_chunk_rows(&plan, &valid_chunk(3_u64, 3_u64, 1_u64));
        assert_eq!(stale_scan, Err(ResumableMigrationError::InvalidStep));

        let stale_drain_ckpt =
            DurableMigrationCheckpoint::decode_mac_bytes(&plan, &MAC_KEY_A, &encoded).unwrap();
        let stale_drain = VerifiedChunkStep::resume_from_durable_checkpoint(
            &plan,
            &MAC_KEY_A,
            stale_drain_ckpt,
            &[],
        )
        .unwrap()
        .drain_dirty_row(&plan, &valid_row(2_u64, 1_u64));
        assert_eq!(stale_drain, Err(ResumableMigrationError::InvalidStep));

        let repaired = step
            .scan_chunk_rows(&plan, &valid_chunk(3_u64, 3_u64, 2_u64))
            .unwrap()
            .drain_dirty_row(&plan, &valid_row(2_u64, 2_u64))
            .unwrap();
        assert_eq!(repaired.dirty_keys(), <&[u64]>::default());
        assert_eq!(repaired.violated_keys(), <&[u64]>::default());

        let admitted = repaired
            .seal_completion(&plan)
            .unwrap()
            .admit_cutover(&plan, 2_u64)
            .unwrap();
        assert_eq!(admitted.admitted_at_rev(), 2_u64);
    }

    #[test]
    fn write_after_seal_and_law_set_digest_mismatch_are_refused() {
        let plan_a = VerifiedMigrationPlan::verify(
            base_schema(),
            evolved_schema(),
            4_u64,
            2_u64,
            STORE_ID_A,
            LAW_DIGEST_A,
        )
        .unwrap();
        let plan_b = VerifiedMigrationPlan::verify(
            base_schema(),
            evolved_schema(),
            4_u64,
            2_u64,
            STORE_ID_A,
            LAW_DIGEST_B,
        )
        .unwrap();
        assert_ne!(plan_a.plan_digest(), plan_b.plan_digest());
        assert_eq!(plan_a.law_set_digest(), LAW_DIGEST_A);

        let seal_stale = plan_a
            .begin(5_u64)
            .scan_chunk_rows(&plan_a, &valid_chunk(0_u64, 4_u64, 5_u64))
            .unwrap()
            .seal_completion(&plan_a)
            .unwrap();
        assert_eq!(
            seal_stale.admit_cutover(&plan_a, 6_u64),
            Err(ResumableMigrationError::Refused(
                MigrationRefusalReason::StaleStoreRevision,
            ))
        );

        let seal_wrong_laws = plan_a
            .begin(5_u64)
            .scan_chunk_rows(&plan_a, &valid_chunk(0_u64, 4_u64, 5_u64))
            .unwrap()
            .seal_completion(&plan_a)
            .unwrap();
        assert_eq!(
            seal_wrong_laws.admit_cutover(&plan_b, 5_u64),
            Err(ResumableMigrationError::Refused(
                MigrationRefusalReason::PlanDigestMismatch,
            ))
        );
    }

    #[test]
    fn sealing_empty_plan_cannot_admit_large_plan_cutover() {
        let empty_plan = VerifiedMigrationPlan::verify(
            base_schema(),
            evolved_schema(),
            0_u64,
            1_u64,
            STORE_ID_A,
            LAW_DIGEST_A,
        )
        .unwrap();
        let large_plan = VerifiedMigrationPlan::verify(
            base_schema(),
            evolved_schema(),
            25_000_u64,
            1_u64,
            STORE_ID_A,
            LAW_DIGEST_A,
        )
        .unwrap();
        assert_ne!(empty_plan.plan_digest(), large_plan.plan_digest());

        let empty_seal = empty_plan
            .begin(1_u64)
            .seal_completion(&empty_plan)
            .unwrap();
        assert_eq!(
            empty_seal.admit_cutover(&large_plan, 1_u64),
            Err(ResumableMigrationError::Refused(
                MigrationRefusalReason::PlanDigestMismatch,
            ))
        );
    }

    #[test]
    fn non_contiguous_chunk_and_unrepaired_slot_violation_are_refused() {
        let plan = VerifiedMigrationPlan::verify(
            base_schema(),
            evolved_schema(),
            4_u64,
            5_u64,
            STORE_ID_A,
            LAW_DIGEST_A,
        )
        .unwrap();
        assert_eq!(
            plan.begin(1_u64).scan_chunk_rows(&plan, &[]),
            Err(ResumableMigrationError::InvalidStep)
        );
        assert_eq!(
            plan.begin(1_u64)
                .scan_chunk_rows(&plan, &[valid_row(1_u64, 1_u64)]),
            Err(ResumableMigrationError::InvalidStep)
        );

        let mut bad_rows = valid_chunk(0_u64, 4_u64, 1_u64);
        bad_rows[3] = missing_required_row(3_u64, 1_u64);
        let seal = plan
            .begin(1_u64)
            .scan_chunk_rows(&plan, &bad_rows)
            .unwrap()
            .seal_completion(&plan)
            .unwrap();
        assert_eq!(seal.violated_keys(), &[3_u64]);
        assert_eq!(
            seal.admit_cutover(&plan, 1_u64),
            Err(ResumableMigrationError::Refused(
                MigrationRefusalReason::SchemaViolationsPresent,
            ))
        );
    }

    #[test]
    fn permanent_property_id_encoding_duplicate_and_default_rules_enforced() {
        let dropped_id = vec![PropertySlot {
            permanent_id: 101_u64,
            encoding: SchemaEncoding::Integer,
            nullable: false,
            has_default: false,
        }];
        assert_eq!(
            VerifiedMigrationPlan::verify(
                base_schema(),
                dropped_id,
                5_000_u64,
                1_u64,
                STORE_ID_A,
                LAW_DIGEST_A,
            ),
            Err(ResumableMigrationError::InvalidSchemaTransition)
        );

        let changed_encoding = vec![
            PropertySlot {
                permanent_id: 101_u64,
                encoding: SchemaEncoding::Text,
                nullable: false,
                has_default: false,
            },
            PropertySlot {
                permanent_id: 102_u64,
                encoding: SchemaEncoding::Text,
                nullable: true,
                has_default: false,
            },
        ];
        assert_eq!(
            VerifiedMigrationPlan::verify(
                base_schema(),
                changed_encoding,
                5_000_u64,
                1_u64,
                STORE_ID_A,
                LAW_DIGEST_A,
            ),
            Err(ResumableMigrationError::InvalidSchemaTransition)
        );

        let missing_default = vec![
            PropertySlot {
                permanent_id: 101_u64,
                encoding: SchemaEncoding::Integer,
                nullable: false,
                has_default: false,
            },
            PropertySlot {
                permanent_id: 102_u64,
                encoding: SchemaEncoding::Text,
                nullable: true,
                has_default: false,
            },
            PropertySlot {
                permanent_id: 103_u64,
                encoding: SchemaEncoding::Decimal,
                nullable: false,
                has_default: false,
            },
        ];
        assert_eq!(
            VerifiedMigrationPlan::verify(
                base_schema(),
                missing_default,
                15_000_u64,
                1_u64,
                STORE_ID_A,
                LAW_DIGEST_A,
            ),
            Err(ResumableMigrationError::InvalidSchemaTransition)
        );
    }
}
