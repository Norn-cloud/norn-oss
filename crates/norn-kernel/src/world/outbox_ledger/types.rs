use std::fmt;

use serde::{Deserialize, Deserializer, Serialize, Serializer};

use super::super::outbox::{OperationKey, OutboxState, Queue};

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct OutboxDigest([u8; 32]);

impl OutboxDigest {
    #[must_use]
    pub const fn from_bytes(bytes: [u8; 32]) -> Self {
        Self(bytes)
    }

    #[must_use]
    pub const fn as_bytes(&self) -> &[u8; 32] {
        &self.0
    }

    #[must_use]
    pub fn from_hex(hex: &str) -> Option<Self> {
        norn_ir::runtime::hex::decode(hex).map(Self)
    }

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

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct GenerationKey {
    pub operation: OperationKey,
    pub generation: u64,
}

#[derive(
    Debug, Clone, Copy, Default, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize,
)]
#[serde(rename_all = "camelCase")]
pub enum ProviderDedupContract {
    #[default]
    None,
    OperationKeyIdempotent,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct DispatchProof {
    pub operation: OperationKey,
    pub generation: u64,
    pub claim_commit_seq: u64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(tag = "source", rename_all = "camelCase", deny_unknown_fields)]
pub enum OutcomeEvidence {
    DispatchProof { proof: DispatchProof },
    Resolved,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(tag = "source", rename_all = "camelCase", deny_unknown_fields)]
pub enum OutcomeSource {
    DispatchProof { claim_commit_seq: u64 },
    Resolved,
    Reconciliation,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(tag = "decision", rename_all = "camelCase", deny_unknown_fields)]
pub enum ReconciliationDecision {
    ConfirmedOutcome {
        ok: bool,
        outcome_digest: OutboxDigest,
    },
    AuthorizeReissue {
        next_generation: u64,
    },
    RequireCompensation,
    NotDispatched,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum ClaimClosure {
    Expired,
    TimedOut,
    Unknown,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "camelCase", deny_unknown_fields)]
pub enum OutboxRecordKind {
    Requested {
        queue: Queue,
        payload_digest: OutboxDigest,
        dedup_contract: ProviderDedupContract,
        commit_seq: u64,
    },
    Dispatched {
        claim_commit_seq: u64,
    },
    Outcome {
        evidence: OutcomeEvidence,
        ok: bool,
        outcome_digest: OutboxDigest,
        commit_seq: u64,
    },
    CrashObserved,
    ClaimClosed {
        reason: ClaimClosure,
        commit_seq: u64,
    },
    RestoreFenced {
        commit_seq: u64,
    },
    Reconciliation {
        decision: ReconciliationDecision,
        commit_seq: u64,
    },
    Compensation {
        ok: bool,
        commit_seq: u64,
    },
    Consumed {
        commit_seq: u64,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct OutboxRecord {
    pub operation: OperationKey,
    pub generation: u64,
    pub kind: OutboxRecordKind,
}

impl OutboxRecord {
    #[must_use]
    pub const fn key(&self) -> GenerationKey {
        GenerationKey {
            operation: self.operation,
            generation: self.generation,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum ApplyStatus {
    Applied,
    IdempotentDuplicate,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, thiserror::Error)]
pub enum OutboxLedgerRefusal {
    #[error("cannot replay an empty outbox record log")]
    EmptyLog,
    #[error("an operation ledger must begin with a Requested record")]
    NotInitialized,
    #[error("record operation key does not match this outbox ledger")]
    OperationMismatch,
    #[error("record references an unknown outbox generation")]
    UnknownGeneration,
    #[error("record names a stale or non-active outbox generation")]
    StaleGeneration,
    #[error("same-generation reissue carries a different payload digest or dedup contract")]
    PayloadDiverged,
    #[error("outbox queue is fixed at first enqueue and cannot change across generations")]
    QueueChanged,
    #[error("parked outbox commands cannot be claimed for external dispatch")]
    ParkedCannotDispatch,
    #[error("outbox generation has already been durably claimed")]
    AlreadyClaimed,
    #[error("dispatch proof does not match the generation's durable claim")]
    InvalidDispatchProof,
    #[error("generation already has a different recorded outcome")]
    OutcomeDiverged,
    #[error(
        "ambiguous dispatch at generation {generation} requires durable reconciliation before reissue"
    )]
    AmbiguousDispatchRequiresReconciliation { generation: u64 },
    #[error("outbox operation is fenced at generation {fenced_at} pending reconciliation")]
    Fenced { fenced_at: u64 },
    #[error("record does not apply to the outbox operation's current state")]
    NotPending,
    #[error("the claim is closed: only a settlement may decide its outcome")]
    ClaimClosed,
    #[error("the claim is still open: it must end before it can be settled")]
    ClaimOpen,
    #[error("outbox operation is terminal")]
    Terminal,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct RecordedOutcome {
    pub source: OutcomeSource,
    pub ok: bool,
    pub outcome_digest: OutboxDigest,
    pub commit_seq: u64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ReconciliationEntry {
    pub decision: ReconciliationDecision,
    pub commit_seq: u64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "stage", rename_all = "camelCase", deny_unknown_fields)]
pub enum GenerationLifecycle {
    Requested,
    Dispatched {
        proof: DispatchProof,
    },
    OutcomeUnknown {
        proof: DispatchProof,
    },
    Resolved {
        dispatch: Option<DispatchProof>,
        outcome: RecordedOutcome,
    },
    Consumed {
        dispatch: Option<DispatchProof>,
        outcome: RecordedOutcome,
        consumed_commit_seq: u64,
    },
    Withdrawn {
        commit_seq: u64,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "status", rename_all = "camelCase", deny_unknown_fields)]
pub enum GenerationFenceState {
    Unfenced,
    ReconciledUnfenced,
    Fenced { commit_seq: u64 },
    ReconciledAfterFence { commit_seq: u64 },
}

impl GenerationFenceState {
    #[must_use]
    pub const fn fenced_commit_seq(self) -> Option<u64> {
        match self {
            Self::Unfenced | Self::ReconciledUnfenced => None,
            Self::Fenced { commit_seq } | Self::ReconciledAfterFence { commit_seq } => {
                Some(commit_seq)
            }
        }
    }

    #[must_use]
    pub const fn has_reconciled_outcome(self) -> bool {
        matches!(
            self,
            Self::ReconciledUnfenced | Self::ReconciledAfterFence { .. }
        )
    }

    #[must_use]
    pub const fn mark_fenced(self, commit_seq: u64) -> Self {
        let next = match self.fenced_commit_seq() {
            Some(existing) if existing > commit_seq => existing,
            Some(_) | None => commit_seq,
        };
        Self::Fenced { commit_seq: next }
    }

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

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct GenerationRecord {
    pub generation: u64,
    pub queue: Queue,
    pub payload_digest: OutboxDigest,
    pub dedup_contract: ProviderDedupContract,
    pub enqueue_commit_seq: u64,
    pub lifecycle: GenerationLifecycle,
    pub restore_fence: GenerationFenceState,
    pub reconciliations: Vec<ReconciliationEntry>,
}

impl GenerationRecord {
    #[must_use]
    pub const fn dispatch(&self) -> Option<DispatchProof> {
        match self.lifecycle {
            GenerationLifecycle::Requested | GenerationLifecycle::Withdrawn { .. } => None,
            GenerationLifecycle::Dispatched { proof }
            | GenerationLifecycle::OutcomeUnknown { proof } => Some(proof),
            GenerationLifecycle::Resolved { dispatch, .. }
            | GenerationLifecycle::Consumed { dispatch, .. } => dispatch,
        }
    }

    #[must_use]
    pub const fn outcome(&self) -> Option<RecordedOutcome> {
        match self.lifecycle {
            GenerationLifecycle::Requested
            | GenerationLifecycle::Dispatched { .. }
            | GenerationLifecycle::OutcomeUnknown { .. }
            | GenerationLifecycle::Withdrawn { .. } => None,
            GenerationLifecycle::Resolved { outcome, .. }
            | GenerationLifecycle::Consumed { outcome, .. } => Some(outcome),
        }
    }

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
            | GenerationLifecycle::Resolved { .. }
            | GenerationLifecycle::Withdrawn { .. } => None,
        }
    }

    #[must_use]
    pub const fn fenced_commit_seq(&self) -> Option<u64> {
        self.restore_fence.fenced_commit_seq()
    }

    #[must_use]
    pub const fn is_outcome_unknown(&self) -> bool {
        matches!(self.lifecycle, GenerationLifecycle::OutcomeUnknown { .. })
    }

    #[must_use]
    pub const fn is_ambiguous_dispatch(&self) -> bool {
        matches!(
            self.lifecycle,
            GenerationLifecycle::Dispatched { .. } | GenerationLifecycle::OutcomeUnknown { .. }
        )
    }

    #[must_use]
    pub const fn has_reconciled_outcome(&self) -> bool {
        self.restore_fence.has_reconciled_outcome()
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ReissueAuthorization {
    pub from_generation: u64,
    pub next_generation: u64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(tag = "status", rename_all = "camelCase", deny_unknown_fields)]
pub enum CompensationStatus {
    Pending {
        for_generation: u64,
        attempts: u32,
    },
    Compensated {
        for_generation: u64,
        commit_seq: u64,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct HeadProjection {
    pub operation: OperationKey,
    pub queue: Queue,
    pub generation: u64,
    pub payload_digest: OutboxDigest,
    pub dedup_contract: ProviderDedupContract,
    pub state: OutboxState,
    pub outcome: Option<RecordedOutcome>,
}
