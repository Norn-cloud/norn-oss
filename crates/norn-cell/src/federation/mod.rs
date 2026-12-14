//! SQLite-backed authority-boundary federation for the commitment actor.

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

/// Retain outside the actor store under authenticated host control. A candidate
/// backup cannot be trusted to state its own last acknowledged position.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct RecoveryCheckpoint {
    scope: String,
    owner: CellOwnership,
    topology: String,
    head: crate::LedgerHead,
}

impl RecoveryCheckpoint {
    /// Last durable ledger position covered by this checkpoint.
    #[must_use]
    pub const fn head(&self) -> &crate::LedgerHead {
        &self.head
    }
}

/// One actor turn's durable identity and committed frontier.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ActorReceipt {
    /// Cell ownership under which the turn committed.
    pub owner: CellOwnership,
    /// Sequence of the underlying cell receipt.
    pub commit_seq: u64,
    /// Outbox message committed with this receipt, if the turn produced one.
    pub outgoing: Option<CommitmentEnvelope>,
}

/// A read and the exact durable commit it observed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FrontierRead<T> {
    /// Snapshot result.
    pub value: T,
    /// Committed state from which the result was derived.
    pub frontier: CellFrontier,
}

/// One local authority command. The caller supplies a durable per-cell request key.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(tag = "op", rename_all = "snake_case", rename_all_fields = "camelCase")]
pub enum CellCommand<'a> {
    /// Install this cell's quota share from an admitted common genesis.
    Install(&'a EscrowBudget),
    /// Consume only locally held rights.
    Spend {
        /// Quota to debit.
        budget: &'a EscrowId,
        /// Positive units to consume.
        amount: u64,
    },
    /// Move unspent rights into an outbound commitment.
    Reserve {
        /// Destination authority.
        target: &'a CellId,
        /// Quota whose rights will be transferred.
        budget: &'a EscrowId,
        /// Positive units to reserve.
        amount: u64,
        /// Exclusive settlement deadline in logical milliseconds.
        expires_at: u64,
    },
    /// Decide a delivered reservation as its target.
    Resolve {
        /// Origin reservation identity.
        id: &'a CommitmentId,
        /// Accepted, expired, or released.
        state: CommitmentState,
    },
    /// Mark a message as delivered after the receiver durably acknowledged it.
    Acknowledge {
        /// Sender receipt sequence of the acknowledged message.
        commit_seq: u64,
    },
    /// Move the same logical cell to a fresh ownership generation after draining.
    Rotate,
    /// Fence a drained source and start the split handoff.
    Fence {
        /// Destination of the authority handoff.
        destination: &'a CellId,
    },
    /// Record that the fenced snapshot was durably copied.
    SnapshotCopied,
    /// Publish the redirect after destination activation.
    HandOff,
}

/// Persisted stages of a drained authority handoff.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(
    tag = "stage",
    content = "destination",
    rename_all = "snake_case",
    deny_unknown_fields
)]
pub enum CellSplitHandoff {
    /// The cell is serving actor commands.
    Active,
    /// Writes and incoming messages are refused while the snapshot is copied.
    Fenced(CellId),
    /// The destination has a copied snapshot but the source is still fenced.
    SnapshotCopied(CellId),
    /// Requests to the retired source are redirected.
    HandedOff(CellId),
}

/// A refused actor turn, or an infrastructure failure.
#[derive(Debug, thiserror::Error)]
pub enum FederationError {
    /// Existing cell storage or admission failure.
    #[error(transparent)]
    Store(#[from] CellError),
    /// Quota refusal.
    #[error(transparent)]
    Escrow(#[from] EscrowError),
    /// Commitment wire or state-machine refusal.
    #[error(transparent)]
    Commitment(#[from] CommitmentError),
    /// This ownership token no longer names the authority.
    #[error("stale or wrong cell ownership")]
    StaleOwnership,
    /// The sender does not match the independently authenticated current owner.
    #[error("commitment sender is stale or does not match the message")]
    StaleSender,
    /// The topology does not allow this exchange or does not contain this cell.
    #[error("cell placement does not permit the operation")]
    Placement,
    /// A fenced source is waiting on the handoff.
    #[error("cell is fenced")]
    Fenced,
    /// The named cell now owns the retired source's authority.
    #[error("cell authority moved to {0:?}")]
    Redirect(CellId),
    /// A split cannot discard unresolved reservations or undelivered outbox messages.
    #[error("drain reservations and the outbox before changing ownership")]
    InFlight,
    /// A handoff step was used outside its required predecessor.
    #[error("invalid cell handoff transition")]
    InvalidHandoff,
    /// The escrow genesis is missing or does not include this participant.
    #[error("unknown escrow quota or participant")]
    UnknownBudget,
    /// The receiver has no matching reserved commitment.
    #[error("no matching reserved commitment")]
    UnknownCommitment,
    /// A durable request key or commitment was reused for different content.
    #[error("conflicting retry")]
    ConflictingRetry,
    /// Nothing durable used the supplied outbox sequence.
    #[error("unknown outbox message")]
    UnknownMessage,
    /// The sequence or clock changed during preparation. Retry with the same key.
    #[error("cell frontier advanced during preparation")]
    FrontierAdvanced,
    /// The requested clock is older than the committed cell clock.
    #[error("logical time is older than the committed cell clock")]
    ClockRegression,
}
