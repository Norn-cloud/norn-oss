pub use norn_ir::cell_id::CellId;
use norn_ir::{RuntimeValue, runtime};
use serde::{Deserialize, Serialize};

use crate::escrow::EscrowId;

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(transparent)]
pub struct OwnershipGeneration(pub u64);

impl OwnershipGeneration {
    #[must_use]
    pub const fn next(self) -> Option<Self> {
        match self.0.checked_add(1) {
            Some(next) => Some(Self(next)),
            None => None,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct CellOwnership {
    pub cell: CellId,
    pub generation: OwnershipGeneration,
}

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct CommitmentId {
    pub origin: CellId,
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

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CommitmentState {
    Reserved,
    Accepted,
    Expired,
    Released,
}

impl CommitmentState {
    #[must_use]
    pub const fn is_terminal(self) -> bool {
        !matches!(self, Self::Reserved)
    }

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

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Commitment {
    pub id: CommitmentId,
    pub target: CellId,
    pub budget: EscrowId,
    pub amount: u64,
    pub expires_at: u64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum CommitmentProtocol {
    #[serde(rename = "core.Commitment/v1")]
    V1,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct CommitmentEnvelope {
    pub protocol: CommitmentProtocol,
    pub commitment: Commitment,
    pub state: CommitmentState,
    pub sender_generation: OwnershipGeneration,
    pub sender_commit_seq: u64,
    pub decided_at: u64,
}

#[derive(Debug, PartialEq, Eq, thiserror::Error)]
pub enum CommitmentError {
    #[error("invalid commitment envelope")]
    InvalidEnvelope,
    #[error("invalid commitment transition")]
    InvalidTransition,
    #[error("commitment deadline does not permit the transition")]
    Deadline,
    #[error("commitment codec: {0}")]
    Codec(String),
}

impl CommitmentEnvelope {
    #[must_use]
    pub const fn sender(&self) -> &CellId {
        if self.state.is_terminal() {
            &self.commitment.target
        } else {
            &self.commitment.id.origin
        }
    }

    #[must_use]
    pub const fn recipient(&self) -> &CellId {
        if self.state.is_terminal() {
            &self.commitment.id.origin
        } else {
            &self.commitment.target
        }
    }

    #[must_use]
    pub const fn dedupe_key(&self) -> (&CommitmentId, CommitmentState) {
        (&self.commitment.id, self.state)
    }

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

    pub fn canonical_json(&self) -> Result<Vec<u8>, CommitmentError> {
        self.validate()?;
        runtime::encode(self)
            .map_err(CommitmentError::Codec)?
            .canonical_json()
            .map_err(|error| CommitmentError::Codec(error.to_string()))
    }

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

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(transparent)]
pub struct CellFrontier(std::collections::BTreeMap<CellId, u64>);

impl CellFrontier {
    #[must_use]
    pub fn local(cell: CellId, commit_seq: u64) -> Self {
        Self(std::collections::BTreeMap::from([(cell, commit_seq)]))
    }

    #[must_use]
    pub const fn sequences(&self) -> &std::collections::BTreeMap<CellId, u64> {
        &self.0
    }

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
