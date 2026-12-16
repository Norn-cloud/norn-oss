#![doc = " P5: typed world identity and the pin every snapshot read carries."]
#![doc = ""]
#![doc = " A `&str` world accepts `\"main\"` from a fork; [`WorldId`] does not. A fork"]
#![doc = " is bound to the ledger entry it left its parent at ([`LedgerAnchor`]), so"]
#![doc = " two forks that share a name but not a base are different worlds. The wire"]
#![doc = " form is `main` for the main world (unchanged) and"]
#![doc = " `fork:<seq>:<entry hash>:<name>` for a fork; [`WorldId::parse`] accepts"]
#![doc = " exactly what [`WorldId::encode`] writes."]
#![doc = ""]
#![doc = " [`Bounded`] keeps a truncated answer distinct from a complete one: it has"]
#![doc = " no accessor that drops the distinction, so a consumer must `match`."]

use std::fmt;

use norn_ir::cell_id::CellId;
use serde::{Deserialize, Serialize};

use crate::read_envelope::DefinitionPin;

#[doc = " The wire form of the main world: the only `main` literal a typed world"]
#[doc = " needs."]
pub const MAIN: &str = "main";

const FORK_PREFIX: &str = "fork:";

#[doc = " An immutable ledger entry: its sequence number and its hash."]
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct LedgerAnchor {
    #[doc = " The entry's sequence number (`0` for the empty ledger)."]
    pub seq: u64,
    #[doc = " The entry's hash: 64 lowercase hex digits."]
    pub entry_hash: String,
}

#[doc = " Why a world identity is refused."]
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum WorldIdError {
    #[doc = " A fork name is empty or is the main world's name."]
    #[error("a fork name must be non-empty and not `main`")]
    ForkName,
    #[doc = " A ledger anchor hash is not 64 lowercase hex digits."]
    #[error("a ledger anchor hash must be 64 lowercase hex digits")]
    AnchorHash,
    #[doc = " A fork's base sequence is not a canonical decimal `u64`."]
    #[error("a fork base sequence must be a canonical decimal u64")]
    AnchorSeq,
    #[doc = " The text is neither `main` nor a `fork:` world."]
    #[error("a world is `main` or `fork:<seq>:<hash>:<name>`")]
    Unknown,
}

impl LedgerAnchor {
    #[doc = " An anchor at `seq` with `entry_hash`."]
    #[doc = ""]
    #[doc = " # Errors"]
    #[doc = ""]
    #[doc = " [`WorldIdError::AnchorHash`] unless `entry_hash` is 64 lowercase hex"]
    #[doc = " digits."]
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

#[doc = " A fork world: its name and the parent ledger entry it was taken at."]
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct ForkId {
    name: String,
    base: LedgerAnchor,
}

impl ForkId {
    #[doc = " The fork `name` taken at `base`."]
    #[doc = ""]
    #[doc = " # Errors"]
    #[doc = ""]
    #[doc = " [`WorldIdError::ForkName`] for an empty name or `main`;"]
    #[doc = " [`WorldIdError::AnchorHash`] for a malformed base hash."]
    pub fn new(name: impl Into<String>, base: LedgerAnchor) -> Result<Self, WorldIdError> {
        let name = name.into();
        if name.is_empty() || name == MAIN {
            return Err(WorldIdError::ForkName);
        }
        let base = LedgerAnchor::new(base.seq, base.entry_hash)?;
        Ok(Self { name, base })
    }

    #[doc = " The fork's name."]
    #[must_use]
    pub fn name(&self) -> &str {
        &self.name
    }

    #[doc = " The parent ledger entry the fork was taken at."]
    #[must_use]
    pub const fn base(&self) -> &LedgerAnchor {
        &self.base
    }
}

#[doc = " The world a read or a write belongs to."]
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(try_from = "String", into = "String")]
pub enum WorldId {
    #[doc = " The tenant's authoritative world."]
    Main,
    #[doc = " A scenario fork, bound to its base."]
    Fork(ForkId),
}

impl WorldId {
    #[doc = " Whether this is the main world."]
    #[must_use]
    pub const fn is_main(&self) -> bool {
        matches!(self, Self::Main)
    }

    #[doc = " The wire form: `main`, or `fork:<seq>:<entry hash>:<name>`."]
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

    #[doc = " The world `text` names: exactly the inverse of [`Self::encode`]."]
    #[doc = ""]
    #[doc = " # Errors"]
    #[doc = ""]
    #[doc = " A [`WorldIdError`] for any text [`Self::encode`] does not write."]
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

#[doc = " What one snapshot read is pinned to: the cell, the world, the revision"]
#[doc = " the rows were read at, and the definitions that interpret them. Every"]
#[doc = " artifact derived from the read carries it."]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct SnapshotPin {
    #[doc = " The cell."]
    pub cell: CellId,
    #[doc = " The world."]
    pub world: WorldId,
    #[doc = " The revision (commit count) the snapshot reads at."]
    pub revision: u64,
    #[doc = " The definitions in force at that revision."]
    pub definitions: DefinitionPin,
}

#[doc = " A bounded answer that is either complete or says it was cut short. There"]
#[doc = " is no accessor that drops the distinction: a consumer matches."]
#[must_use = "a bounded answer may be truncated; match it"]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", tag = "kind")]
pub enum Bounded<T> {
    #[doc = " Every member."]
    Complete {
        #[doc = " The answer."]
        value: T,
    },
    #[doc = " The first `limit` members seen; more exist."]
    Truncated {
        #[doc = " The members seen."]
        seen: T,
        #[doc = " The bound that cut the answer short."]
        limit: u32,
    },
}

impl<T> Bounded<T> {
    #[doc = " Whether every member is present."]
    #[must_use]
    pub const fn is_complete(&self) -> bool {
        matches!(self, Self::Complete { .. })
    }

    #[doc = " The same bound over a transformed answer."]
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
