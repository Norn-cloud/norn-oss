use norn_kernel::cell_commitment::{
    CellId, CellOwnership, CommitmentEnvelope, CommitmentError, CommitmentId, CommitmentState,
    OwnershipGeneration,
};
use norn_kernel::escrow::{EscrowAllocation, EscrowBudget, EscrowError, EscrowId};
use serde::{Deserialize, Serialize};

use crate::CellError;

mod actor;
mod decision;
mod storage;

pub use actor::NornCell;
pub use norn_checker::partition_analysis::{
    AuthorityBoundary, AuthorityKind, PartitionPlacement, PartitionTopology,
};
pub use norn_kernel::CellFrontier;
pub(crate) use storage::verify_export_record;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct RecoveryCheckpoint {
    scope: String,
    owner: CellOwnership,
    topology: String,
    head: crate::LedgerHead,
}

impl RecoveryCheckpoint {
    #[must_use]
    pub const fn head(&self) -> &crate::LedgerHead {
        &self.head
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ActorReceipt {
    pub owner: CellOwnership,
    pub commit_seq: u64,
    pub outgoing: Option<CommitmentEnvelope>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FrontierRead<T> {
    pub value: T,
    pub frontier: CellFrontier,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(tag = "op", rename_all = "snake_case", rename_all_fields = "camelCase")]
pub enum CellCommand<'a> {
    Install(&'a EscrowBudget),
    Spend {
        budget: &'a EscrowId,
        amount: u64,
    },
    Reserve {
        target: &'a CellId,
        budget: &'a EscrowId,
        amount: u64,
        expires_at: u64,
    },
    Resolve {
        id: &'a CommitmentId,
        state: CommitmentState,
    },
    Acknowledge {
        commit_seq: u64,
    },
    Rotate,
    Fence {
        destination: &'a CellId,
    },
    SnapshotCopied,
    HandOff,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(
    tag = "stage",
    content = "destination",
    rename_all = "snake_case",
    deny_unknown_fields
)]
pub enum CellSplitHandoff {
    Active,
    Fenced(CellId),
    SnapshotCopied(CellId),
    HandedOff(CellId),
}

#[derive(Debug, thiserror::Error)]
pub enum FederationError {
    #[error(transparent)]
    Store(#[from] CellError),
    #[error(transparent)]
    Escrow(#[from] EscrowError),
    #[error(transparent)]
    Commitment(#[from] CommitmentError),
    #[error("stale or wrong cell ownership")]
    StaleOwnership,
    #[error("commitment sender is stale or does not match the message")]
    StaleSender,
    #[error("cell placement does not permit the operation")]
    Placement,
    #[error("cell is fenced")]
    Fenced,
    #[error("cell authority moved to {0:?}")]
    Redirect(CellId),
    #[error("drain reservations and the outbox before changing ownership")]
    InFlight,
    #[error("invalid cell handoff transition")]
    InvalidHandoff,
    #[error("unknown escrow quota or participant")]
    UnknownBudget,
    #[error("no matching reserved commitment")]
    UnknownCommitment,
    #[error("conflicting retry")]
    ConflictingRetry,
    #[error("unknown outbox message")]
    UnknownMessage,
    #[error("cell frontier advanced during preparation")]
    FrontierAdvanced,
    #[error("logical time is older than the committed cell clock")]
    ClockRegression,
}
