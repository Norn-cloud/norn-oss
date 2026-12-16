#![doc = " SQLite-backed authority-boundary federation for the commitment actor."]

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

#[doc = " Retain outside the actor store under authenticated host control. A candidate"]
#[doc = " backup cannot be trusted to state its own last acknowledged position."]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct RecoveryCheckpoint {
    scope: String,
    owner: CellOwnership,
    topology: String,
    head: crate::LedgerHead,
}

impl RecoveryCheckpoint {
    #[doc = " Last durable ledger position covered by this checkpoint."]
    #[must_use]
    pub const fn head(&self) -> &crate::LedgerHead {
        &self.head
    }
}

#[doc = " One actor turn's durable identity and committed frontier."]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ActorReceipt {
    #[doc = " Cell ownership under which the turn committed."]
    pub owner: CellOwnership,
    #[doc = " Sequence of the underlying cell receipt."]
    pub commit_seq: u64,
    #[doc = " Outbox message committed with this receipt, if the turn produced one."]
    pub outgoing: Option<CommitmentEnvelope>,
}

#[doc = " A read and the exact durable commit it observed."]
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FrontierRead<T> {
    #[doc = " Snapshot result."]
    pub value: T,
    #[doc = " Committed state from which the result was derived."]
    pub frontier: CellFrontier,
}

#[doc = " One local authority command. The caller supplies a durable per-cell request key."]
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(tag = "op", rename_all = "snake_case", rename_all_fields = "camelCase")]
pub enum CellCommand<'a> {
    #[doc = " Install this cell's quota share from an admitted common genesis."]
    Install(&'a EscrowBudget),
    #[doc = " Consume only locally held rights."]
    Spend {
        #[doc = " Quota to debit."]
        budget: &'a EscrowId,
        #[doc = " Positive units to consume."]
        amount: u64,
    },
    #[doc = " Move unspent rights into an outbound commitment."]
    Reserve {
        #[doc = " Destination authority."]
        target: &'a CellId,
        #[doc = " Quota whose rights will be transferred."]
        budget: &'a EscrowId,
        #[doc = " Positive units to reserve."]
        amount: u64,
        #[doc = " Exclusive settlement deadline in logical milliseconds."]
        expires_at: u64,
    },
    #[doc = " Decide a delivered reservation as its target."]
    Resolve {
        #[doc = " Origin reservation identity."]
        id: &'a CommitmentId,
        #[doc = " Accepted, expired, or released."]
        state: CommitmentState,
    },
    #[doc = " Mark a message as delivered after the receiver durably acknowledged it."]
    Acknowledge {
        #[doc = " Sender receipt sequence of the acknowledged message."]
        commit_seq: u64,
    },
    #[doc = " Move the same logical cell to a fresh ownership generation after draining."]
    Rotate,
    #[doc = " Fence a drained source and start the split handoff."]
    Fence {
        #[doc = " Destination of the authority handoff."]
        destination: &'a CellId,
    },
    #[doc = " Record that the fenced snapshot was durably copied."]
    SnapshotCopied,
    #[doc = " Publish the redirect after destination activation."]
    HandOff,
}

#[doc = " Persisted stages of a drained authority handoff."]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(
    tag = "stage",
    content = "destination",
    rename_all = "snake_case",
    deny_unknown_fields
)]
pub enum CellSplitHandoff {
    #[doc = " The cell is serving actor commands."]
    Active,
    #[doc = " Writes and incoming messages are refused while the snapshot is copied."]
    Fenced(CellId),
    #[doc = " The destination has a copied snapshot but the source is still fenced."]
    SnapshotCopied(CellId),
    #[doc = " Requests to the retired source are redirected."]
    HandedOff(CellId),
}

#[doc = " A refused actor turn, or an infrastructure failure."]
#[derive(Debug, thiserror::Error)]
pub enum FederationError {
    #[doc = " Existing cell storage or admission failure."]
    #[error(transparent)]
    Store(#[from] CellError),
    #[doc = " Quota refusal."]
    #[error(transparent)]
    Escrow(#[from] EscrowError),
    #[doc = " Commitment wire or state-machine refusal."]
    #[error(transparent)]
    Commitment(#[from] CommitmentError),
    #[doc = " This ownership token no longer names the authority."]
    #[error("stale or wrong cell ownership")]
    StaleOwnership,
    #[doc = " The sender does not match the independently authenticated current owner."]
    #[error("commitment sender is stale or does not match the message")]
    StaleSender,
    #[doc = " The topology does not allow this exchange or does not contain this cell."]
    #[error("cell placement does not permit the operation")]
    Placement,
    #[doc = " A fenced source is waiting on the handoff."]
    #[error("cell is fenced")]
    Fenced,
    #[doc = " The named cell now owns the retired source's authority."]
    #[error("cell authority moved to {0:?}")]
    Redirect(CellId),
    #[doc = " A split cannot discard unresolved reservations or undelivered outbox messages."]
    #[error("drain reservations and the outbox before changing ownership")]
    InFlight,
    #[doc = " A handoff step was used outside its required predecessor."]
    #[error("invalid cell handoff transition")]
    InvalidHandoff,
    #[doc = " The escrow genesis is missing or does not include this participant."]
    #[error("unknown escrow quota or participant")]
    UnknownBudget,
    #[doc = " The receiver has no matching reserved commitment."]
    #[error("no matching reserved commitment")]
    UnknownCommitment,
    #[doc = " A durable request key or commitment was reused for different content."]
    #[error("conflicting retry")]
    ConflictingRetry,
    #[doc = " Nothing durable used the supplied outbox sequence."]
    #[error("unknown outbox message")]
    UnknownMessage,
    #[doc = " The sequence or clock changed during preparation. Retry with the same key."]
    #[error("cell frontier advanced during preparation")]
    FrontierAdvanced,
    #[doc = " The requested clock is older than the committed cell clock."]
    #[error("logical time is older than the committed cell clock")]
    ClockRegression,
}
