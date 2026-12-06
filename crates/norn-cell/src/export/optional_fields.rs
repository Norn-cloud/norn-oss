//! Closed domain enums replacing flat `Option<T>` metadata on [`ExportRecord`]
//! and `ExportRecordRef` while preserving 100% byte-identical wire JSON and
//! content-addressed export hashes.

use serde::{Deserialize, Deserializer, Serialize, Serializer};

use crate::ModelDefinitionSnapshot;
use crate::automation_outbox::{AutomationInlineEvidence, AutomationOutboxContinuation};

/// Optional version-zero initial model snapshot carried on genesis export records.
#[derive(Debug, Clone, Default, PartialEq)]
pub enum ExportInitialModel {
    /// No initial model snapshot recorded on this export record.
    #[default]
    None,
    /// Typed initial model definitions for a version-zero prefix.
    Snapshot(ModelDefinitionSnapshot),
}

impl ExportInitialModel {
    /// Wrap an optional model snapshot.
    #[must_use]
    pub fn from_option(snapshot: Option<ModelDefinitionSnapshot>) -> Self {
        match snapshot {
            Some(model) => Self::Snapshot(model),
            None => Self::None,
        }
    }

    /// True when no initial model snapshot is present.
    #[must_use]
    pub const fn is_none(&self) -> bool {
        matches!(self, Self::None)
    }

    /// True when an initial model snapshot is present.
    #[must_use]
    pub const fn is_some(&self) -> bool {
        matches!(self, Self::Snapshot(_))
    }

    /// Borrow the snapshot, if present.
    #[must_use]
    pub const fn as_ref(&self) -> Option<&ModelDefinitionSnapshot> {
        match self {
            Self::None => None,
            Self::Snapshot(model) => Some(model),
        }
    }
}

impl Serialize for ExportInitialModel {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        match self {
            Self::None => serializer.serialize_none(),
            Self::Snapshot(model) => serializer.serialize_some(model),
        }
    }
}

impl<'de> Deserialize<'de> for ExportInitialModel {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        Ok(Self::from_option(
            Option::<ModelDefinitionSnapshot>::deserialize(deserializer)?,
        ))
    }
}

/// Borrowing view of [`ExportInitialModel`] for zero-clone export hashing.
#[derive(Debug, Clone, Copy)]
pub(crate) enum ExportInitialModelRef<'a> {
    None,
    Snapshot(&'a ModelDefinitionSnapshot),
}

impl<'a> ExportInitialModelRef<'a> {
    pub(crate) const fn from_option(snapshot: Option<&'a ModelDefinitionSnapshot>) -> Self {
        match snapshot {
            Some(model) => Self::Snapshot(model),
            None => Self::None,
        }
    }

    #[allow(
        clippy::trivially_copy_pass_by_ref,
        reason = "serde skip_serializing_if requires &self"
    )]
    pub(crate) const fn is_none(&self) -> bool {
        matches!(self, Self::None)
    }
}

impl Serialize for ExportInitialModelRef<'_> {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        match self {
            Self::None => serializer.serialize_none(),
            Self::Snapshot(model) => serializer.serialize_some(model),
        }
    }
}

/// ENGINE-UPGRADE-1: storage version of the engine that committed an export record.
///
/// Records written before the field existed carry [`Self::LegacyV1`] (omitted on
/// the wire) and count as storage version 1.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum ExportStorageVersion {
    /// Legacy pre-versioned export record (counts as storage version 1).
    #[default]
    LegacyV1,
    /// Explicit engine storage version recorded on the wire.
    Version(u32),
}

impl ExportStorageVersion {
    /// Wrap an optional wire storage version.
    #[must_use]
    pub const fn from_option(version: Option<u32>) -> Self {
        match version {
            Some(v) => Self::Version(v),
            None => Self::LegacyV1,
        }
    }

    /// True when the field is absent on the wire ([`Self::LegacyV1`]).
    #[must_use]
    pub const fn is_legacy(self) -> bool {
        matches!(self, Self::LegacyV1)
    }

    /// Effective storage version (`1` for [`Self::LegacyV1`]).
    #[must_use]
    pub const fn effective(self) -> u32 {
        match self {
            Self::LegacyV1 => 1,
            Self::Version(v) => v,
        }
    }

    /// Wire representation as `Option<u32>`.
    #[must_use]
    pub const fn as_option(self) -> Option<u32> {
        match self {
            Self::LegacyV1 => None,
            Self::Version(v) => Some(v),
        }
    }

    /// Return the recorded storage version, or `default` for [`Self::LegacyV1`].
    #[must_use]
    pub const fn unwrap_or(self, default: u32) -> u32 {
        match self {
            Self::LegacyV1 => default,
            Self::Version(v) => v,
        }
    }
}

impl PartialEq<Option<u32>> for ExportStorageVersion {
    fn eq(&self, other: &Option<u32>) -> bool {
        self.as_option() == *other
    }
}

impl PartialEq<ExportStorageVersion> for Option<u32> {
    fn eq(&self, other: &ExportStorageVersion) -> bool {
        *self == other.as_option()
    }
}

#[allow(
    clippy::trivially_copy_pass_by_ref,
    reason = "serde skip_serializing_if requires a reference predicate"
)]
pub(crate) const fn is_legacy_storage_version(version: &ExportStorageVersion) -> bool {
    version.is_legacy()
}

impl Serialize for ExportStorageVersion {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        match self {
            Self::LegacyV1 => serializer.serialize_none(),
            Self::Version(v) => serializer.serialize_some(v),
        }
    }
}

impl<'de> Deserialize<'de> for ExportStorageVersion {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        Ok(Self::from_option(Option::<u32>::deserialize(deserializer)?))
    }
}

/// Optional automation continuation recorded when matching paused in a commit.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub enum ExportAutomationContinuation {
    /// Automation matching completed inline (no pause).
    #[default]
    None,
    /// Automation matching paused and recorded this continuation cursor.
    Paused(AutomationOutboxContinuation),
}

impl ExportAutomationContinuation {
    /// Wrap an optional continuation record.
    #[must_use]
    pub fn from_option(continuation: Option<AutomationOutboxContinuation>) -> Self {
        match continuation {
            Some(row) => Self::Paused(row),
            None => Self::None,
        }
    }

    /// True when no automation continuation is present.
    #[must_use]
    pub const fn is_none(&self) -> bool {
        matches!(self, Self::None)
    }

    /// Borrow the continuation record, if paused.
    #[must_use]
    pub const fn as_ref(&self) -> Option<&AutomationOutboxContinuation> {
        match self {
            Self::None => None,
            Self::Paused(row) => Some(row),
        }
    }
}

impl Serialize for ExportAutomationContinuation {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        match self {
            Self::None => serializer.serialize_none(),
            Self::Paused(row) => serializer.serialize_some(row),
        }
    }
}

impl<'de> Deserialize<'de> for ExportAutomationContinuation {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        Ok(Self::from_option(
            Option::<AutomationOutboxContinuation>::deserialize(deserializer)?,
        ))
    }
}

/// Borrowing view of [`ExportAutomationContinuation`] for zero-clone export hashing.
#[derive(Debug, Clone, Copy)]
pub(crate) enum ExportAutomationContinuationRef<'a> {
    None,
    Paused(&'a AutomationOutboxContinuation),
}

impl<'a> ExportAutomationContinuationRef<'a> {
    pub(crate) const fn from_option(
        continuation: Option<&'a AutomationOutboxContinuation>,
    ) -> Self {
        match continuation {
            Some(row) => Self::Paused(row),
            None => Self::None,
        }
    }

    #[allow(
        clippy::trivially_copy_pass_by_ref,
        reason = "serde skip_serializing_if requires &self"
    )]
    pub(crate) const fn is_none(&self) -> bool {
        matches!(self, Self::None)
    }
}

impl Serialize for ExportAutomationContinuationRef<'_> {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        match self {
            Self::None => serializer.serialize_none(),
            Self::Paused(row) => serializer.serialize_some(row),
        }
    }
}

/// Optional inline automation-candidate evidence recorded before a matcher v2 pause.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub enum ExportAutomationInline {
    /// No inline evidence recorded.
    #[default]
    None,
    /// Inline candidate evidence recorded before the pause.
    Recorded(AutomationInlineEvidence),
}

impl ExportAutomationInline {
    /// Wrap optional inline evidence.
    #[must_use]
    pub fn from_option(evidence: Option<AutomationInlineEvidence>) -> Self {
        match evidence {
            Some(inline) => Self::Recorded(inline),
            None => Self::None,
        }
    }

    /// True when no inline evidence is present.
    #[must_use]
    pub const fn is_none(&self) -> bool {
        matches!(self, Self::None)
    }

    /// Borrow the inline evidence, if present.
    #[must_use]
    pub const fn as_ref(&self) -> Option<&AutomationInlineEvidence> {
        match self {
            Self::None => None,
            Self::Recorded(inline) => Some(inline),
        }
    }

    /// Clone into an `Option<AutomationInlineEvidence>`.
    #[must_use]
    pub fn to_option(&self) -> Option<AutomationInlineEvidence> {
        self.as_ref().cloned()
    }
}

impl Serialize for ExportAutomationInline {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        match self {
            Self::None => serializer.serialize_none(),
            Self::Recorded(inline) => serializer.serialize_some(inline),
        }
    }
}

impl<'de> Deserialize<'de> for ExportAutomationInline {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        Ok(Self::from_option(
            Option::<AutomationInlineEvidence>::deserialize(deserializer)?,
        ))
    }
}

/// Borrowing view of [`ExportAutomationInline`] for zero-clone export hashing.
#[derive(Debug, Clone, Copy)]
pub(crate) enum ExportAutomationInlineRef<'a> {
    None,
    Recorded(&'a AutomationInlineEvidence),
}

impl<'a> ExportAutomationInlineRef<'a> {
    pub(crate) const fn from_option(evidence: Option<&'a AutomationInlineEvidence>) -> Self {
        match evidence {
            Some(inline) => Self::Recorded(inline),
            None => Self::None,
        }
    }

    #[allow(
        clippy::trivially_copy_pass_by_ref,
        reason = "serde skip_serializing_if requires &self"
    )]
    pub(crate) const fn is_none(&self) -> bool {
        matches!(self, Self::None)
    }
}

impl Serialize for ExportAutomationInlineRef<'_> {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        match self {
            Self::None => serializer.serialize_none(),
            Self::Recorded(inline) => serializer.serialize_some(inline),
        }
    }
}
