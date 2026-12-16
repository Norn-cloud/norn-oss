#![doc = " The frozen `core.Commitment/v1` wire contract and pure reservation state machine."]

pub use norn_ir::cell_id::CellId;
use norn_ir::{RuntimeValue, runtime};
use serde::{Deserialize, Serialize};

use crate::escrow::EscrowId;

#[doc = " Monotonic fencing token. A restored store retains the last committed generation."]
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(transparent)]
pub struct OwnershipGeneration(pub u64);

impl OwnershipGeneration {
    #[doc = " The only valid successor. Exhausted generations cannot be reused."]
    #[must_use]
    pub const fn next(self) -> Option<Self> {
        match self.0.checked_add(1) {
            Some(next) => Some(Self(next)),
            None => None,
        }
    }
}

#[doc = " Authenticated routing identity for a cell's present owner."]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct CellOwnership {
    #[doc = " Stable logical identity."]
    pub cell: CellId,
    #[doc = " Current ownership fence."]
    pub generation: OwnershipGeneration,
}

#[doc = " A reservation has one identity for its entire life."]
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct CommitmentId {
    #[doc = " The allocating cell."]
    pub origin: CellId,
    #[doc = " The origin's durable commit frontier at reservation."]
    pub origin_commit_seq: u64,
}

impl std::fmt::Display for CommitmentId {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            formatter,
            "{}/{}",
            self.origin.as_str(),
            self.origin_commit_seq
        )
    }
}

#[doc = " One reservation and at most one terminal state."]
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CommitmentState {
    #[doc = " Rights were debited at the origin and await the target's decision."]
    Reserved,
    #[doc = " The target took the reserved rights before the deadline."]
    Accepted,
    #[doc = " The target recorded expiry at or after the deadline."]
    Expired,
    #[doc = " The target declined the reservation before the deadline."]
    Released,
}

impl CommitmentState {
    #[doc = " Whether this transition concludes the reservation."]
    #[must_use]
    pub const fn is_terminal(self) -> bool {
        !matches!(self, Self::Reserved)
    }

    #[doc = " Admit the target's terminal decision exactly once, at its recorded logical time."]
    pub fn complete(self, next: Self, now: u64, deadline: u64) -> Result<Self, CommitmentError> {
        let terminal = match (self, next) {
            (Self::Reserved, Self::Accepted) => Self::Accepted,
            (Self::Reserved, Self::Expired) => Self::Expired,
            (Self::Reserved, Self::Released) => Self::Released,
            (Self::Reserved, Self::Reserved)
            | (Self::Accepted | Self::Expired | Self::Released, _) => {
                return Err(CommitmentError::InvalidTransition);
            }
        };
        terminal.check_deadline(now, deadline)?;
        Ok(terminal)
    }

    #[doc = " The stable v1 state spelling used in the durable dedupe key."]
    #[must_use]
    pub const fn wire_name(self) -> &'static str {
        match self {
            Self::Reserved => "reserved",
            Self::Accepted => "accepted",
            Self::Expired => "expired",
            Self::Released => "released",
        }
    }

    fn check_deadline(self, now: u64, deadline: u64) -> Result<(), CommitmentError> {
        if (self == Self::Expired) == (now >= deadline) {
            Ok(())
        } else {
            Err(CommitmentError::Deadline)
        }
    }
}

#[doc = " Terms that both actors retain unchanged until settlement."]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Commitment {
    #[doc = " Origin and committed reservation sequence."]
    pub id: CommitmentId,
    #[doc = " The sole authority for the terminal transition."]
    pub target: CellId,
    #[doc = " The immutable quota genesis."]
    pub budget: EscrowId,
    #[doc = " Positive units of otherwise unused escrow."]
    pub amount: u64,
    #[doc = " Exclusive acceptance and release deadline, in logical milliseconds."]
    pub expires_at: u64,
}

#[doc = " Version tag of the canonical commitment envelope."]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum CommitmentProtocol {
    #[doc = " Escrow reservation and settlement protocol."]
    #[serde(rename = "core.Commitment/v1")]
    V1,
}

#[doc = " An immutable outbox message. The receiver deduplicates by reservation and transition."]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct CommitmentEnvelope {
    #[doc = " Wire version."]
    pub protocol: CommitmentProtocol,
    #[doc = " Common reservation terms, echoed in the terminal message."]
    pub commitment: Commitment,
    #[doc = " The protocol transition committed by the sender."]
    pub state: CommitmentState,
    #[doc = " The sender's generation at the sending commit."]
    pub sender_generation: OwnershipGeneration,
    #[doc = " The sender's receipt sequence at the sending commit."]
    pub sender_commit_seq: u64,
    #[doc = " The sender's committed logical time."]
    pub decided_at: u64,
}

#[doc = " Malformed wire data or an invalid state-machine transition."]
#[derive(Debug, PartialEq, Eq, thiserror::Error)]
pub enum CommitmentError {
    #[doc = " The envelope does not describe a valid committed transition."]
    #[error("invalid commitment envelope")]
    InvalidEnvelope,
    #[doc = " Only a reserved commitment can advance to a terminal state."]
    #[error("invalid commitment transition")]
    InvalidTransition,
    #[doc = " The requested decision is on the wrong side of the expiry deadline."]
    #[error("commitment deadline does not permit the transition")]
    Deadline,
    #[doc = " JSON decoding, canonicalization, or canonical byte validation failed."]
    #[error("commitment codec: {0}")]
    Codec(String),
}

impl CommitmentEnvelope {
    #[doc = " Sender deduced from the transition: the origin reserves and the target settles."]
    #[must_use]
    pub const fn sender(&self) -> &CellId {
        if self.state.is_terminal() {
            &self.commitment.target
        } else {
            &self.commitment.id.origin
        }
    }

    #[doc = " The cell allowed to receive the transition."]
    #[must_use]
    pub const fn recipient(&self) -> &CellId {
        if self.state.is_terminal() {
            &self.commitment.id.origin
        } else {
            &self.commitment.target
        }
    }

    #[doc = " Durable receiver dedupe identity. A conflicting terminal state must also"]
    #[doc = " be refused by the reservation state machine."]
    #[must_use]
    pub const fn dedupe_key(&self) -> (&CommitmentId, CommitmentState) {
        (&self.commitment.id, self.state)
    }

    #[doc = " Check the versioned message structure and expiry evidence."]
    pub fn validate(&self) -> Result<(), CommitmentError> {
        let terms = &self.commitment;
        if terms.id.origin == terms.target
            || terms.amount == 0
            || terms.id.origin_commit_seq == 0
            || self.sender_commit_seq == 0
            || (!self.state.is_terminal() && self.sender_commit_seq != terms.id.origin_commit_seq)
        {
            return Err(CommitmentError::InvalidEnvelope);
        }
        self.state.check_deadline(self.decided_at, terms.expires_at)
    }

    #[doc = " Encode exact Norn1 canonical JSON, including full 64-bit counters."]
    pub fn canonical_json(&self) -> Result<Vec<u8>, CommitmentError> {
        self.validate()?;
        runtime::encode(self)
            .map_err(CommitmentError::Codec)?
            .canonical_json()
            .map_err(|error| CommitmentError::Codec(error.to_string()))
    }

    #[doc = " Decode only the canonical byte representation of a valid v1 envelope."]
    pub fn from_canonical_json(bytes: &[u8]) -> Result<Self, CommitmentError> {
        let value = RuntimeValue::from_json_text(bytes)
            .map_err(|error| CommitmentError::Codec(error.to_string()))?;
        let envelope: Self = runtime::decode(&value).map_err(CommitmentError::Codec)?;
        if envelope.canonical_json()? != bytes {
            return Err(CommitmentError::Codec(
                "expected canonical bytes".to_owned(),
            ));
        }
        Ok(envelope)
    }
}

#[doc = " Exact committed versions observed by a read. Combining entries does not"]
#[doc = " imply a globally atomic snapshot across the cells."]
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(transparent)]
pub struct CellFrontier(std::collections::BTreeMap<CellId, u64>);

impl CellFrontier {
    #[doc = " A local read at one committed sequence (zero denotes genesis)."]
    #[must_use]
    pub fn local(cell: CellId, commit_seq: u64) -> Self {
        Self(std::collections::BTreeMap::from([(cell, commit_seq)]))
    }

    #[doc = " The exact sequence observed for each contributing cell."]
    #[must_use]
    pub const fn sequences(&self) -> &std::collections::BTreeMap<CellId, u64> {
        &self.0
    }

    #[doc = " Join compatible observations. Report the first cell read at two"]
    #[doc = " different versions and leave both original frontiers intact."]
    pub fn merge(&self, other: &Self) -> Result<Self, CellId> {
        let mut joined = self.0.clone();
        for (cell, seq) in &other.0 {
            if joined
                .insert(cell.clone(), *seq)
                .is_some_and(|earlier| earlier != *seq)
            {
                return Err(cell.clone());
            }
        }
        Ok(Self(joined))
    }
}
