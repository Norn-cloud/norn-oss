#![doc = " Core immutable record, proof, and projection types for [`super::OperationLedger`]."]

use std::fmt;

use serde::{Deserialize, Deserializer, Serialize, Serializer};

use super::super::outbox::{OperationKey, OutboxState, Queue};

#[doc = " A 32-byte SHA-256 digest encoded as 64 lowercase hexadecimal digits."]
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct OutboxDigest([u8; 32]);

impl OutboxDigest {
    #[doc = " Wrap 32 raw digest bytes."]
    #[must_use]
    pub const fn from_bytes(bytes: [u8; 32]) -> Self {
        Self(bytes)
    }

    #[doc = " The digest's 32 raw bytes."]
    #[must_use]
    pub const fn as_bytes(&self) -> &[u8; 32] {
        &self.0
    }

    #[doc = " Parse 64 lowercase hexadecimal digits into an [`OutboxDigest`]."]
    #[must_use]
    pub fn from_hex(hex: &str) -> Option<Self> {
        norn_ir::runtime::hex::decode(hex).map(Self)
    }

    #[doc = " Render the digest as 64 lowercase hexadecimal digits."]
    #[must_use]
    pub fn to_hex(&self) -> String {
        norn_ir::runtime::hex::encode(&self.0)
    }
}

impl fmt::Display for OutboxDigest {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(&self.to_hex())
    }
}

impl Serialize for OutboxDigest {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(&self.to_hex())
    }
}

impl<'de> Deserialize<'de> for OutboxDigest {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let text = String::deserialize(deserializer)?;
        Self::from_hex(&text).ok_or_else(|| {
            serde::de::Error::custom("outbox digest must be 64 lowercase hex digits")
        })
    }
}

#[doc = " Immutable primary key of one generation of a business operation."]
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct GenerationKey {
    #[doc = " Generation-free identity of the business operation."]
    pub operation: OperationKey,
    #[doc = " Strictly increasing generation number within `operation`."]
    pub generation: u64,
}

#[doc = " Declared deduplication contract of the external provider performing this"]
#[doc = " operation (`EFFECT-IDENTITY-1`)."]
#[derive(
    Debug, Clone, Copy, Default, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize,
)]
#[serde(rename_all = "camelCase")]
pub enum ProviderDedupContract {
    #[doc = " The provider does not guarantee idempotent deduplication across"]
    #[doc = " reissues. Ambiguous dispatches require durable reconciliation before"]
    #[doc = " issuing a newer generation."]
    #[default]
    None,
    #[doc = " The provider guarantees idempotent deduplication keyed by the"]
    #[doc = " generation-free [`OperationKey`]. An ambiguous dispatch may be reissued"]
    #[doc = " automatically only when the payload digest is unchanged and no restore"]
    #[doc = " fence is active."]
    OperationKeyIdempotent,
}

#[doc = " Immutable proof that `(operation, generation)` was durably claimed before"]
#[doc = " external dispatch at `claim_commit_seq`."]
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct DispatchProof {
    #[doc = " The claimed operation."]
    pub operation: OperationKey,
    #[doc = " The claimed generation."]
    pub generation: u64,
    #[doc = " The durable commit sequence that recorded the claim."]
    pub claim_commit_seq: u64,
}

#[doc = " How an [`OutboxRecordKind::Outcome`] was established."]
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(tag = "source", rename_all = "camelCase", deny_unknown_fields)]
pub enum OutcomeEvidence {
    #[doc = " Provider response tied to its original claim by [`DispatchProof`]."]
    DispatchProof {
        #[doc = " Exact claim proof of the generation that produced this outcome."]
        proof: DispatchProof,
    },
    #[doc = " Cell-resolved without external dispatch (for example a `Queue::Parked`"]
    #[doc = " cell-issued receipt or a fork's simulated outcome)."]
    Resolved,
}

#[doc = " Provenance recorded on a generation's settled [`RecordedOutcome`]."]
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(tag = "source", rename_all = "camelCase", deny_unknown_fields)]
pub enum OutcomeSource {
    #[doc = " Established by a provider reply matching the generation's [`DispatchProof`]."]
    DispatchProof {
        #[doc = " The claim commit sequence from the verified [`DispatchProof`]."]
        claim_commit_seq: u64,
    },
    #[doc = " Resolved by the cell without an external dispatch."]
    Resolved,
    #[doc = " Explicitly confirmed by durable reconciliation evidence."]
    Reconciliation,
}

#[doc = " Durable reconciliation decision recorded for an ambiguous or fenced generation."]
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(tag = "decision", rename_all = "camelCase", deny_unknown_fields)]
pub enum ReconciliationDecision {
    #[doc = " Provider lookup or operator evidence confirmed the external outcome of"]
    #[doc = " `generation`."]
    ConfirmedOutcome {
        #[doc = " Whether the confirmed external outcome succeeded."]
        ok: bool,
        #[doc = " Canonical SHA-256 digest of the confirmed outcome payload."]
        outcome_digest: OutboxDigest,
    },
    #[doc = " Explicitly authorizes issuing `next_generation` (strictly above the"]
    #[doc = " active generation and any active restore fence)."]
    AuthorizeReissue {
        #[doc = " The exact newer generation authorized for reissue."]
        next_generation: u64,
    },
    #[doc = " Marks the operation for separately authorized compensation."]
    RequireCompensation,
}

#[doc = " The immutable fact carried by one [`OutboxRecord`]."]
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "camelCase", deny_unknown_fields)]
pub enum OutboxRecordKind {
    #[doc = " First enqueue or reissue request for `(operation, generation)`."]
    Requested {
        #[doc = " Queue assigned at first enqueue; immutable across generations."]
        queue: Queue,
        #[doc = " Canonical SHA-256 digest of the command payload."]
        payload_digest: OutboxDigest,
        #[doc = " Provider deduplication contract declared for this generation."]
        dedup_contract: ProviderDedupContract,
        #[doc = " Commit sequence that enqueued this generation."]
        commit_seq: u64,
    },
    #[doc = " Durable claim before external dispatch of `(operation, generation)`."]
    Dispatched {
        #[doc = " Commit sequence that durably recorded the claim."]
        claim_commit_seq: u64,
    },
    #[doc = " Recorded outcome for `(operation, generation)`."]
    Outcome {
        #[doc = " Evidence binding this outcome to its generation."]
        evidence: OutcomeEvidence,
        #[doc = " Whether the outcome is a success."]
        ok: bool,
        #[doc = " Canonical SHA-256 digest of the recorded outcome payload."]
        outcome_digest: OutboxDigest,
        #[doc = " Commit sequence at which this outcome was recorded."]
        commit_seq: u64,
    },
    #[doc = " Host restart observed an in-flight dispatch whose external outcome is"]
    #[doc = " unknown; preserves the generation's [`DispatchProof`]."]
    CrashObserved,
    #[doc = " Restore fenced the operation at `generation`."]
    RestoreFenced {
        #[doc = " Commit sequence / restore marker sequence."]
        commit_seq: u64,
    },
    #[doc = " Durable reconciliation decision for an ambiguous or fenced generation."]
    Reconciliation {
        #[doc = " The reconciliation decision taken."]
        decision: ReconciliationDecision,
        #[doc = " Commit sequence that durably recorded reconciliation."]
        commit_seq: u64,
    },
    #[doc = " Compensation attempt outcome for `generation`."]
    Compensation {
        #[doc = " Whether compensation completed."]
        ok: bool,
        #[doc = " Commit sequence recording the compensation attempt."]
        commit_seq: u64,
    },
    #[doc = " Consuming commit settled the active generation's recorded outcome."]
    Consumed {
        #[doc = " Commit sequence that consumed the outcome."]
        commit_seq: u64,
    },
}

#[doc = " One append-only, immutable outbox ledger record keyed by `(operation, generation)`."]
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct OutboxRecord {
    #[doc = " The generation-free business operation identity."]
    pub operation: OperationKey,
    #[doc = " The generation this record pertains to."]
    pub generation: u64,
    #[doc = " The immutable lifecycle fact recorded for `(operation, generation)`."]
    pub kind: OutboxRecordKind,
}

impl OutboxRecord {
    #[doc = " The `(operation, generation)` key of this record."]
    #[must_use]
    pub const fn key(&self) -> GenerationKey {
        GenerationKey {
            operation: self.operation,
            generation: self.generation,
        }
    }
}

#[doc = " Outcome of applying one [`OutboxRecord`] to an [`super::OperationLedger`]."]
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum ApplyStatus {
    #[doc = " The record advanced or appended immutable state on the ledger."]
    Applied,
    #[doc = " The record was an exact idempotent duplicate of already-recorded state."]
    IdempotentDuplicate,
}

#[doc = " Why [`super::OperationLedger::start`], [`super::OperationLedger::apply`], or"]
#[doc = " [`super::OperationLedger::replay`] refused a record. A refusal never mutates state."]
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, thiserror::Error)]
pub enum OutboxLedgerRefusal {
    #[doc = " Cannot replay an empty record slice."]
    #[error("cannot replay an empty outbox record log")]
    EmptyLog,
    #[doc = " The first record for an operation must be `Requested`."]
    #[error("an operation ledger must begin with a Requested record")]
    NotInitialized,
    #[doc = " The record targets a different [`OperationKey`] than this ledger."]
    #[error("record operation key does not match this outbox ledger")]
    OperationMismatch,
    #[doc = " The record names a generation that has never been requested."]
    #[error("record references an unknown outbox generation")]
    UnknownGeneration,
    #[doc = " The record names an older or non-active generation where only the active"]
    #[doc = " generation is permitted."]
    #[error("record names a stale or non-active outbox generation")]
    StaleGeneration,
    #[doc = " Same-generation `Requested` carried a different payload digest or dedup"]
    #[doc = " contract."]
    #[error("same-generation reissue carries a different payload digest or dedup contract")]
    PayloadDiverged,
    #[doc = " A newer generation tried to move the operation to a different [`Queue`]."]
    #[error("outbox queue is fixed at first enqueue and cannot change across generations")]
    QueueChanged,
    #[doc = " A `Queue::Parked` command cannot be claimed for external dispatch."]
    #[error("parked outbox commands cannot be claimed for external dispatch")]
    ParkedCannotDispatch,
    #[doc = " The generation was already durably claimed (`Dispatched`)."]
    #[error("outbox generation has already been durably claimed")]
    AlreadyClaimed,
    #[doc = " The supplied [`DispatchProof`] does not match the generation's durable claim."]
    #[error("dispatch proof does not match the generation's durable claim")]
    InvalidDispatchProof,
    #[doc = " A conflicting outcome was submitted for a generation that already has a"]
    #[doc = " recorded outcome."]
    #[error("generation already has a different recorded outcome")]
    OutcomeDiverged,
    #[doc = " Reissuing over an ambiguous dispatch requires durable reconciliation (or"]
    #[doc = " `ProviderDedupContract::OperationKeyIdempotent` with an identical payload)."]
    #[error(
        "ambiguous dispatch at generation {generation} requires durable reconciliation before reissue"
    )]
    AmbiguousDispatchRequiresReconciliation {
        #[doc = " The generation whose external outcome is still ambiguous."]
        generation: u64,
    },
    #[doc = " A restore fence at `fenced_at` blocks this transition until durable"]
    #[doc = " reconciliation resolves or authorizes a generation strictly above it."]
    #[error("outbox operation is fenced at generation {fenced_at} pending reconciliation")]
    Fenced {
        #[doc = " Highest generation fenced by a restore."]
        fenced_at: u64,
    },
    #[doc = " The record does not apply to the operation's current lifecycle state."]
    #[error("record does not apply to the outbox operation's current state")]
    NotPending,
    #[doc = " The operation is terminal (`Consumed` or `Compensated`) and refuses"]
    #[doc = " further lifecycle transitions (except late verified dispatch-proof"]
    #[doc = " evidence attaching to a prior dispatched generation)."]
    #[error("outbox operation is terminal")]
    Terminal,
}

#[doc = " Immutable recorded outcome attached to one generation."]
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct RecordedOutcome {
    #[doc = " How this outcome was established."]
    pub source: OutcomeSource,
    #[doc = " Whether the outcome succeeded."]
    pub ok: bool,
    #[doc = " Canonical SHA-256 digest of the outcome payload."]
    pub outcome_digest: OutboxDigest,
    #[doc = " Commit sequence at which this outcome was recorded."]
    pub commit_seq: u64,
}

#[doc = " One append-only reconciliation entry recorded on a generation."]
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ReconciliationEntry {
    #[doc = " The reconciliation decision recorded."]
    pub decision: ReconciliationDecision,
    #[doc = " Commit sequence at which reconciliation was recorded."]
    pub commit_seq: u64,
}

#[doc = " Write-once lifecycle progression of one `(operation, generation)` record."]
#[doc = ""]
#[doc = " Illegal combinations (such as an unknown outcome without a dispatch proof,"]
#[doc = " or consumption before an outcome exists) are unrepresentable by construction."]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "stage", rename_all = "camelCase", deny_unknown_fields)]
pub enum GenerationLifecycle {
    #[doc = " Enqueued and not yet claimed or resolved."]
    Requested,
    #[doc = " Durably claimed for external dispatch with no recorded outcome yet."]
    Dispatched {
        #[doc = " Durable dispatch proof for this generation (write-once)."]
        proof: DispatchProof,
    },
    #[doc = " Claimed for external dispatch and a crash was observed before any outcome."]
    OutcomeUnknown {
        #[doc = " Durable dispatch proof for this generation (write-once)."]
        proof: DispatchProof,
    },
    #[doc = " An immutable outcome was established (directly resolved, via dispatch"]
    #[doc = " proof, or via durable reconciliation)."]
    Resolved {
        #[doc = " Durable dispatch proof if this generation was claimed (write-once)."]
        dispatch: Option<DispatchProof>,
        #[doc = " Immutable outcome established for this generation (write-once)."]
        outcome: RecordedOutcome,
    },
    #[doc = " This generation's outcome was durably consumed."]
    Consumed {
        #[doc = " Durable dispatch proof if this generation was claimed (write-once)."]
        dispatch: Option<DispatchProof>,
        #[doc = " Immutable outcome established for this generation (write-once)."]
        outcome: RecordedOutcome,
        #[doc = " Commit sequence that consumed this generation's outcome (write-once)."]
        consumed_commit_seq: u64,
    },
}

#[doc = " Restore-fence and post-restore reconciliation status of one generation."]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "status", rename_all = "camelCase", deny_unknown_fields)]
pub enum GenerationFenceState {
    #[doc = " Neither restore-fenced nor reconciled."]
    Unfenced,
    #[doc = " Outcome confirmed by durable reconciliation without a restore fence."]
    ReconciledUnfenced,
    #[doc = " Restored at `commit_seq` and awaiting durable reconciliation."]
    Fenced {
        #[doc = " Highest restore fence commit sequence recorded on this generation."]
        commit_seq: u64,
    },
    #[doc = " Restored at `commit_seq` and durably reconciled after that fence."]
    ReconciledAfterFence {
        #[doc = " Highest restore fence commit sequence recorded on this generation."]
        commit_seq: u64,
    },
}

impl GenerationFenceState {
    #[doc = " Highest restore fence commit sequence recorded on this generation, if any."]
    #[must_use]
    pub const fn fenced_commit_seq(self) -> Option<u64> {
        match self {
            Self::Unfenced | Self::ReconciledUnfenced => None,
            Self::Fenced { commit_seq } | Self::ReconciledAfterFence { commit_seq } => {
                Some(commit_seq)
            }
        }
    }

    #[doc = " Whether durable reconciliation confirmed this generation's outcome after"]
    #[doc = " its most recent restore fence."]
    #[must_use]
    pub const fn has_reconciled_outcome(self) -> bool {
        matches!(
            self,
            Self::ReconciledUnfenced | Self::ReconciledAfterFence { .. }
        )
    }

    #[doc = " Record a restore fence at `commit_seq`, clearing any prior post-restore"]
    #[doc = " reconciliation confirmation."]
    #[must_use]
    pub const fn mark_fenced(self, commit_seq: u64) -> Self {
        let next = match self.fenced_commit_seq() {
            Some(existing) if existing > commit_seq => existing,
            Some(_) | None => commit_seq,
        };
        Self::Fenced { commit_seq: next }
    }

    #[doc = " Record durable outcome reconciliation while retaining any fence sequence."]
    #[must_use]
    pub const fn mark_reconciled(self) -> Self {
        match self {
            Self::Unfenced | Self::ReconciledUnfenced => Self::ReconciledUnfenced,
            Self::Fenced { commit_seq } | Self::ReconciledAfterFence { commit_seq } => {
                Self::ReconciledAfterFence { commit_seq }
            }
        }
    }
}

#[doc = " Immutable per-generation history retained for `(operation, generation)`."]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct GenerationRecord {
    #[doc = " Generation number."]
    pub generation: u64,
    #[doc = " Queue fixed at first enqueue."]
    pub queue: Queue,
    #[doc = " Canonical payload digest of this generation."]
    pub payload_digest: OutboxDigest,
    #[doc = " Provider deduplication contract declared for this generation."]
    pub dedup_contract: ProviderDedupContract,
    #[doc = " Commit sequence that enqueued this generation."]
    pub enqueue_commit_seq: u64,
    #[doc = " Write-once dispatch, outcome, and consumption lifecycle of this generation."]
    pub lifecycle: GenerationLifecycle,
    #[doc = " Restore-fence and reconciliation confirmation status of this generation."]
    pub restore_fence: GenerationFenceState,
    #[doc = " Append-only reconciliation records targeting this generation."]
    pub reconciliations: Vec<ReconciliationEntry>,
}

impl GenerationRecord {
    #[doc = " Durable dispatch proof if this generation was claimed (write-once)."]
    #[must_use]
    pub const fn dispatch(&self) -> Option<DispatchProof> {
        match self.lifecycle {
            GenerationLifecycle::Requested => None,
            GenerationLifecycle::Dispatched { proof }
            | GenerationLifecycle::OutcomeUnknown { proof } => Some(proof),
            GenerationLifecycle::Resolved { dispatch, .. }
            | GenerationLifecycle::Consumed { dispatch, .. } => dispatch,
        }
    }

    #[doc = " Immutable outcome once established for this generation (write-once)."]
    #[must_use]
    pub const fn outcome(&self) -> Option<RecordedOutcome> {
        match self.lifecycle {
            GenerationLifecycle::Requested
            | GenerationLifecycle::Dispatched { .. }
            | GenerationLifecycle::OutcomeUnknown { .. } => None,
            GenerationLifecycle::Resolved { outcome, .. }
            | GenerationLifecycle::Consumed { outcome, .. } => Some(outcome),
        }
    }

    #[doc = " Commit sequence that consumed this generation's outcome, if any (write-once)."]
    #[must_use]
    pub const fn consumed_commit_seq(&self) -> Option<u64> {
        match self.lifecycle {
            GenerationLifecycle::Consumed {
                consumed_commit_seq,
                ..
            } => Some(consumed_commit_seq),
            GenerationLifecycle::Requested
            | GenerationLifecycle::Dispatched { .. }
            | GenerationLifecycle::OutcomeUnknown { .. }
            | GenerationLifecycle::Resolved { .. } => None,
        }
    }

    #[doc = " Restore fence commit sequence if restored at this generation."]
    #[must_use]
    pub const fn fenced_commit_seq(&self) -> Option<u64> {
        self.restore_fence.fenced_commit_seq()
    }

    #[doc = " Whether a crash was observed while this generation's dispatch had no outcome."]
    #[must_use]
    pub const fn is_outcome_unknown(&self) -> bool {
        matches!(self.lifecycle, GenerationLifecycle::OutcomeUnknown { .. })
    }

    #[doc = " Whether this generation was durably claimed and still has no outcome."]
    #[must_use]
    pub const fn is_ambiguous_dispatch(&self) -> bool {
        matches!(
            self.lifecycle,
            GenerationLifecycle::Dispatched { .. } | GenerationLifecycle::OutcomeUnknown { .. }
        )
    }

    #[doc = " Whether durable reconciliation confirmed this generation's outcome"]
    #[doc = " after any restore fence on this generation."]
    #[must_use]
    pub const fn has_reconciled_outcome(&self) -> bool {
        self.restore_fence.has_reconciled_outcome()
    }
}

#[doc = " Bound reissue authorization tying a reconciliation decision to the exact"]
#[doc = " source generation that authorized `next_generation`."]
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ReissueAuthorization {
    #[doc = " The active generation that recorded `AuthorizeReissue`."]
    pub from_generation: u64,
    #[doc = " The exact newer generation authorized for reissue."]
    pub next_generation: u64,
}

#[doc = " Compensation lifecycle status on an [`super::OperationLedger`]."]
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(tag = "status", rename_all = "camelCase", deny_unknown_fields)]
pub enum CompensationStatus {
    #[doc = " Compensation was requested and has failed `attempts` times so far."]
    Pending {
        #[doc = " The generation being compensated."]
        for_generation: u64,
        #[doc = " Count of failed compensation attempts."]
        attempts: u32,
    },
    #[doc = " Compensation succeeded. Terminal."]
    Compensated {
        #[doc = " The generation that was compensated."]
        for_generation: u64,
        #[doc = " Commit sequence recording completion."]
        commit_seq: u64,
    },
}

#[doc = " Pure projection of the mutable queue head derived solely from an"]
#[doc = " [`super::OperationLedger`]."]
#[doc = ""]
#[doc = " Reflects only the active generation: late evidence attaching to superseded"]
#[doc = " prior generations never alters `HeadProjection` (inspect prior successes via"]
#[doc = " [`super::OperationLedger::prior_confirmed_successes`])."]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct HeadProjection {
    #[doc = " Business operation identity."]
    pub operation: OperationKey,
    #[doc = " Queue fixed at first enqueue."]
    pub queue: Queue,
    #[doc = " Current active generation."]
    pub generation: u64,
    #[doc = " Payload digest of the active generation."]
    pub payload_digest: OutboxDigest,
    #[doc = " Declared provider dedup contract of the active generation."]
    pub dedup_contract: ProviderDedupContract,
    #[doc = " Derived lifecycle state of the active head."]
    pub state: OutboxState,
    #[doc = " Visible outcome of the active head (`None` if unfenced outcome absent or"]
    #[doc = " masked by an unreconciled restore fence). Never carries an older"]
    #[doc = " generation's outcome."]
    pub outcome: Option<RecordedOutcome>,
}
