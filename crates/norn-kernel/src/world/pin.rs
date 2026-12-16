use std::fmt;

use norn_ir::cell_id::CellId;
use serde::{Deserialize, Serialize};

use crate::read_envelope::DefinitionPin;

pub const MAIN: &str = "main";

const FORK_PREFIX: &str = "fork:";

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct LedgerAnchor {
    pub seq: u64,
    pub entry_hash: String,
}

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum WorldIdError {
    #[error("a fork name must be non-empty and not `main`")]
    ForkName,
    #[error("a ledger anchor hash must be 64 lowercase hex digits")]
    AnchorHash,
    #[error("a fork base sequence must be a canonical decimal u64")]
    AnchorSeq,
    #[error("a world is `main` or `fork:<seq>:<hash>:<name>`")]
    Unknown,
}

impl LedgerAnchor {
    pub fn new(seq: u64, entry_hash: impl Into<String>) -> Result<Self, WorldIdError> {
        let entry_hash = entry_hash.into();
        if entry_hash.len() != 64
            || !entry_hash
                .bytes()
                .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
        {
            return Err(WorldIdError::AnchorHash);
        }
        Ok(Self { seq, entry_hash })
    }
}

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct ForkId {
    name: String,
    base: LedgerAnchor,
}

impl ForkId {
    pub fn new(name: impl Into<String>, base: LedgerAnchor) -> Result<Self, WorldIdError> {
        let name = name.into();
        if name.is_empty() || name == MAIN {
            return Err(WorldIdError::ForkName);
        }
        let base = LedgerAnchor::new(base.seq, base.entry_hash)?;
        Ok(Self { name, base })
    }

    #[must_use]
    pub fn name(&self) -> &str {
        &self.name
    }

    #[must_use]
    pub const fn base(&self) -> &LedgerAnchor {
        &self.base
    }
}

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(try_from = "String", into = "String")]
pub enum WorldId {
    Main,
    Fork(ForkId),
}

impl WorldId {
    #[must_use]
    pub const fn is_main(&self) -> bool {
        matches!(self, Self::Main)
    }

    #[must_use]
    pub fn encode(&self) -> String {
        match self {
            Self::Main => MAIN.to_owned(),
            Self::Fork(fork) => format!(
                "{FORK_PREFIX}{}:{}:{}",
                fork.base.seq, fork.base.entry_hash, fork.name
            ),
        }
    }

    pub fn parse(text: &str) -> Result<Self, WorldIdError> {
        if text == MAIN {
            return Ok(Self::Main);
        }
        let rest = text
            .strip_prefix(FORK_PREFIX)
            .ok_or(WorldIdError::Unknown)?;
        let (seq, rest) = rest.split_once(':').ok_or(WorldIdError::Unknown)?;
        let (hash, name) = rest.split_once(':').ok_or(WorldIdError::Unknown)?;
        let canonical = seq.bytes().all(|byte| byte.is_ascii_digit())
            && !seq.is_empty()
            && (seq == "0" || !seq.starts_with('0'));
        if !canonical {
            return Err(WorldIdError::AnchorSeq);
        }
        let seq = seq.parse().map_err(|_overflow| WorldIdError::AnchorSeq)?;
        Ok(Self::Fork(ForkId::new(
            name,
            LedgerAnchor::new(seq, hash)?,
        )?))
    }
}

impl fmt::Display for WorldId {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(&self.encode())
    }
}

impl From<WorldId> for String {
    fn from(world: WorldId) -> Self {
        world.encode()
    }
}

impl TryFrom<String> for WorldId {
    type Error = WorldIdError;

    fn try_from(text: String) -> Result<Self, Self::Error> {
        Self::parse(&text)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct SnapshotPin {
    pub cell: CellId,
    pub world: WorldId,
    pub revision: u64,
    pub definitions: DefinitionPin,
}

#[must_use = "a bounded answer may be truncated; match it"]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", tag = "kind")]
pub enum Bounded<T> {
    Complete { value: T },
    Truncated { seen: T, limit: u32 },
}

impl<T> Bounded<T> {
    #[must_use]
    pub const fn is_complete(&self) -> bool {
        matches!(self, Self::Complete { .. })
    }

    pub fn map<U>(self, transform: impl FnOnce(T) -> U) -> Bounded<U> {
        match self {
            Self::Complete { value } => Bounded::Complete {
                value: transform(value),
            },
            Self::Truncated { seen, limit } => Bounded::Truncated {
                seen: transform(seen),
                limit,
            },
        }
    }
}
