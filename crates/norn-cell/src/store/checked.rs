use super::{
    CellError, CommitBatch, CommitOrigin, HostStore, Model, Receipt, SqlEngine, hash_json,
};
use crate::engine_release::KEPT_VALUES_VERSION;
use crate::export::ExportRecord;
use crate::host::VerifiedSubmission;
use norn_kernel::action_commit::v2_commit::V2Admitted;
use std::collections::BTreeSet;

#[derive(Clone, Copy)]
pub(crate) struct KeptValues(());

impl KeptValues {
    pub(crate) const fn of_action(_admitted: &V2Admitted) -> Self {
        Self(())
    }

    fn of_record(record: &ExportRecord) -> Option<Self> {
        (record.storage_version.effective() >= KEPT_VALUES_VERSION).then_some(Self(()))
    }
}

pub(crate) struct WritePermit<'a>(&'a CommitBatch, u64, BTreeSet<String>, Option<KeptValues>);

impl<'a> WritePermit<'a> {
    pub(crate) fn into_parts(self) -> (&'a CommitBatch, u64, BTreeSet<String>, Option<KeptValues>) {
        (self.0, self.1, self.2, self.3)
    }
}

pub(super) enum Evidence {
    Submitted(VerifiedSubmission),
    Internal,
    #[cfg(test)]
    Fixture,
}

#[doc = r"```compile_fail,E0451
use norn_cell::store::{CheckedBatch, CommitBatch, FactWriteRow};
fn missing<T>() -> T { unreachable!() }
fn forge(raw: Vec<FactWriteRow>) -> CheckedBatch {
    CheckedBatch {
        ops: CommitBatch { writes: raw, ..Default::default() },
        base: 0,
        digest: String::new(),
        evidence: missing(),
        traversed: Default::default(),
        keeps: missing(),
    }
}
```"]
#[doc = r"```compile_fail,E0616
use norn_cell::store::CheckedBatch;
fn change(mut checked: CheckedBatch) {
    checked.ops.writes.clear();
}
```"]
#[must_use]
pub struct CheckedBatch {
    ops: CommitBatch,
    base: u64,
    digest: String,
    evidence: Evidence,
    traversed: BTreeSet<String>,
    keeps: Option<KeptValues>,
}

impl CheckedBatch {
    pub(super) fn verify(
        origin: CommitOrigin<'_>,
        submitted: &CommitBatch,
        ops: CommitBatch,
        base: u64,
        evidence: Evidence,
        traversed: BTreeSet<String>,
    ) -> Result<Self, CellError> {
        let host = matches!(origin, CommitOrigin::Host { .. });
        let retained = matches!(origin, CommitOrigin::Retained(_));
        let recordless = ops.writes.is_empty() && ops.links.is_empty() && ops.facts.is_empty();
        let permitted = match &evidence {
            Evidence::Submitted(proof) if host => {
                proof.validate(submitted, base)?;
                ops.writes == submitted.writes
                    && ops.links == submitted.links
                    && ops.facts == submitted.facts
                    && ops.effects == submitted.effects
                    && ops.idempotency_key == submitted.idempotency_key
                    && ops.world == submitted.world
                    && ops.scope == submitted.scope
            }
            Evidence::Submitted(_) => false,
            Evidence::Internal => retained || (!host && recordless),
            #[cfg(test)]
            Evidence::Fixture => matches!(origin, CommitOrigin::Current),
        };
        if !permitted {
            return Err(CellError::DefinitionSnapshotConflict);
        }
        let keeps = if let Evidence::Submitted(proof) = &evidence {
            proof.keeps()
        } else if let CommitOrigin::Retained(record) = origin {
            KeptValues::of_record(record)
        } else {
            None
        };
        let digest = hash_json(&ops)?;
        Ok(Self {
            ops,
            base,
            digest,
            evidence,
            traversed,
            keeps,
        })
    }

    pub(super) const fn operations(&self) -> &CommitBatch {
        &self.ops
    }

    pub(super) fn digest(&self) -> &str {
        &self.digest
    }

    pub(super) fn apply<E: SqlEngine>(
        self,
        store: &HostStore<E>,
        model: &Model,
        write: impl FnOnce(WritePermit<'_>) -> Result<Receipt, CellError>,
    ) -> Result<Receipt, CellError> {
        let seq = self
            .base
            .checked_add(1)
            .ok_or(CellError::OutOfRange("commit sequence"))?;
        let receipt = write(WritePermit(&self.ops, seq, self.traversed, self.keeps))?;
        let body = &receipt.body;
        if seq != body.commit_seq
            || body.request_hash != self.digest
            || body.idempotency_key != self.ops.idempotency_key
            || body.world != self.ops.world
        {
            return Err(CellError::DefinitionSnapshotConflict);
        }
        if let Evidence::Submitted(proof) = self.evidence {
            proof.check_receipt(body)?;
        }
        crate::invariant::check_commit(store, model, self.base, &receipt)?;
        Ok(receipt)
    }
}
