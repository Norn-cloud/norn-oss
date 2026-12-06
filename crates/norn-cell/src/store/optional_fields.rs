//! Closed domain enums replacing flat `Option<T>` flags on [`CommitBatch`] and
//! [`ReceiptBody`] while preserving 100% byte-identical wire JSON and canonical
//! receipt hashes.

use serde::{Deserialize, Deserializer, Serialize, Serializer};

use super::QuantityBatch;

#[allow(
    clippy::trivially_copy_pass_by_ref,
    reason = "serde skip_serializing_if requires a reference predicate"
)]
pub(crate) const fn is_zero(value: &u64) -> bool {
    *value == 0
}

/// Store-generated retry-identity fingerprint for a quantity commit.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub enum QuantityIntentPin {
    /// No quantity retry fingerprint recorded.
    #[default]
    None,
    /// Canonical retry-identity hash derived from submitted inputs and definitions.
    Pinned(String),
}

impl QuantityIntentPin {
    /// Wrap an optional fingerprint string.
    #[must_use]
    pub fn from_option(value: Option<String>) -> Self {
        match value {
            Some(hash) => Self::Pinned(hash),
            None => Self::None,
        }
    }

    /// True when no fingerprint is recorded.
    #[must_use]
    pub const fn is_none(&self) -> bool {
        matches!(self, Self::None)
    }

    /// True when a fingerprint is recorded.
    #[must_use]
    pub const fn is_some(&self) -> bool {
        matches!(self, Self::Pinned(_))
    }

    /// Borrow the recorded fingerprint string, if present.
    #[must_use]
    pub fn as_deref(&self) -> Option<&str> {
        match self {
            Self::None => None,
            Self::Pinned(hash) => Some(hash.as_str()),
        }
    }
}

impl PartialEq<Option<String>> for QuantityIntentPin {
    fn eq(&self, other: &Option<String>) -> bool {
        self.as_deref() == other.as_deref()
    }
}

impl PartialEq<QuantityIntentPin> for Option<String> {
    fn eq(&self, other: &QuantityIntentPin) -> bool {
        self.as_deref() == other.as_deref()
    }
}

impl Serialize for QuantityIntentPin {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        match self {
            Self::None => serializer.serialize_none(),
            Self::Pinned(hash) => serializer.serialize_some(hash),
        }
    }
}

impl<'de> Deserialize<'de> for QuantityIntentPin {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        Ok(Self::from_option(Option::<String>::deserialize(
            deserializer,
        )?))
    }
}

/// Optional additive occurrence-read inputs carried by a [`crate::store::CommitBatch`].
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub enum OccurrenceReadOverrides {
    /// No additional occurrence overrides beyond `marking_reads`.
    #[default]
    Default,
    /// Explicit additive occurrence reads evaluated by the turn.
    Explicit(Vec<norn_kernel::FactExpectation>),
}

impl OccurrenceReadOverrides {
    /// True when no explicit override list is present.
    #[must_use]
    pub const fn is_default(&self) -> bool {
        matches!(self, Self::Default)
    }

    /// Borrow the explicit override slice, if present.
    #[must_use]
    pub fn as_deref(&self) -> Option<&[norn_kernel::FactExpectation]> {
        match self {
            Self::Default => None,
            Self::Explicit(reads) => Some(reads.as_slice()),
        }
    }
}

impl Serialize for OccurrenceReadOverrides {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        match self {
            Self::Default => serializer.serialize_none(),
            Self::Explicit(reads) => serializer.serialize_some(reads),
        }
    }
}

impl<'de> Deserialize<'de> for OccurrenceReadOverrides {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        match Option::<Vec<norn_kernel::FactExpectation>>::deserialize(deserializer)? {
            Some(reads) => Ok(Self::Explicit(reads)),
            None => Ok(Self::Default),
        }
    }
}

/// Typed quantity requests bound into a [`crate::store::ReceiptBody`].
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub enum ReceiptQuantityRequests {
    /// Ordinary commit with no quantity operations.
    #[default]
    None,
    /// Admitted quantity requests in declared order.
    Recorded(QuantityBatch<norn_ir::quantity_ledger::QuantityRequest>),
}

impl ReceiptQuantityRequests {
    /// Wrap an optional quantity request batch.
    #[must_use]
    pub fn from_option(
        batch: Option<QuantityBatch<norn_ir::quantity_ledger::QuantityRequest>>,
    ) -> Self {
        match batch {
            Some(requests) => Self::Recorded(requests),
            None => Self::None,
        }
    }

    /// True when no quantity requests were committed.
    #[must_use]
    pub const fn is_none(&self) -> bool {
        matches!(self, Self::None)
    }

    /// True when quantity requests were committed.
    #[must_use]
    pub const fn is_some(&self) -> bool {
        matches!(self, Self::Recorded(_))
    }

    /// Borrow the recorded request batch, if present.
    #[must_use]
    pub const fn as_ref(
        &self,
    ) -> Option<&QuantityBatch<norn_ir::quantity_ledger::QuantityRequest>> {
        match self {
            Self::None => None,
            Self::Recorded(requests) => Some(requests),
        }
    }
}

impl PartialEq<Option<QuantityBatch<norn_ir::quantity_ledger::QuantityRequest>>>
    for ReceiptQuantityRequests
{
    fn eq(&self, other: &Option<QuantityBatch<norn_ir::quantity_ledger::QuantityRequest>>) -> bool {
        self.as_ref() == other.as_ref()
    }
}

impl PartialEq<ReceiptQuantityRequests>
    for Option<QuantityBatch<norn_ir::quantity_ledger::QuantityRequest>>
{
    fn eq(&self, other: &ReceiptQuantityRequests) -> bool {
        self.as_ref() == other.as_ref()
    }
}

impl Serialize for ReceiptQuantityRequests {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        match self {
            Self::None => serializer.serialize_none(),
            Self::Recorded(requests) => serializer.serialize_some(requests),
        }
    }
}

impl<'de> Deserialize<'de> for ReceiptQuantityRequests {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        Ok(Self::from_option(Option::<
            QuantityBatch<norn_ir::quantity_ledger::QuantityRequest>,
        >::deserialize(deserializer)?))
    }
}

/// Exact quantity results derived under a transaction and bound into a [`crate::store::ReceiptBody`].
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub enum ReceiptQuantityResults {
    /// Ordinary commit with no quantity results.
    #[default]
    None,
    /// Derived quantity results in declared order.
    Recorded(QuantityBatch<norn_kernel::quantity::QuantityResult>),
}

impl ReceiptQuantityResults {
    /// Wrap an optional quantity result batch.
    #[must_use]
    pub fn from_option(
        batch: Option<QuantityBatch<norn_kernel::quantity::QuantityResult>>,
    ) -> Self {
        match batch {
            Some(results) => Self::Recorded(results),
            None => Self::None,
        }
    }

    /// True when no quantity results were recorded.
    #[must_use]
    pub const fn is_none(&self) -> bool {
        matches!(self, Self::None)
    }

    /// True when quantity results were recorded.
    #[must_use]
    pub const fn is_some(&self) -> bool {
        matches!(self, Self::Recorded(_))
    }

    /// Borrow the recorded result batch, if present.
    #[must_use]
    pub const fn as_ref(&self) -> Option<&QuantityBatch<norn_kernel::quantity::QuantityResult>> {
        match self {
            Self::None => None,
            Self::Recorded(results) => Some(results),
        }
    }

    /// Clone into an `Option<QuantityBatch<QuantityResult>>`.
    #[must_use]
    pub fn to_option(&self) -> Option<QuantityBatch<norn_kernel::quantity::QuantityResult>> {
        self.as_ref().cloned()
    }
}

impl Serialize for ReceiptQuantityResults {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        match self {
            Self::None => serializer.serialize_none(),
            Self::Recorded(results) => serializer.serialize_some(results),
        }
    }
}

impl<'de> Deserialize<'de> for ReceiptQuantityResults {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        Ok(Self::from_option(Option::<
            QuantityBatch<norn_kernel::quantity::QuantityResult>,
        >::deserialize(deserializer)?))
    }
}

/// Optional inclusive closing `commit_seq` of an atomic install + backfill span.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum AtomicBackfillSpan {
    /// Commit is not part of an atomic install + backfill span.
    #[default]
    None,
    /// Commit belongs to an atomic span closing at this inclusive `commit_seq`.
    Through(u64),
}

impl AtomicBackfillSpan {
    /// Wrap an optional closing commit sequence.
    #[must_use]
    pub const fn from_option(end: Option<u64>) -> Self {
        match end {
            Some(seq) => Self::Through(seq),
            None => Self::None,
        }
    }

    /// True when the commit is outside any atomic backfill span.
    #[must_use]
    pub const fn is_none(self) -> bool {
        matches!(self, Self::None)
    }

    #[allow(
        clippy::trivially_copy_pass_by_ref,
        reason = "serde skip_serializing_if requires &self"
    )]
    pub(crate) const fn is_none_ref(&self) -> bool {
        matches!(self, Self::None)
    }

    /// True when the commit belongs to an atomic backfill span.
    #[must_use]
    pub const fn is_some(self) -> bool {
        matches!(self, Self::Through(_))
    }

    /// Convert to `Option<u64>`.
    #[must_use]
    pub const fn as_option(self) -> Option<u64> {
        match self {
            Self::None => None,
            Self::Through(seq) => Some(seq),
        }
    }

    /// Return the closing commit sequence, or `default` when outside a span.
    #[must_use]
    pub const fn unwrap_or(self, default: u64) -> u64 {
        match self {
            Self::None => default,
            Self::Through(seq) => seq,
        }
    }

    /// True when the span exists and satisfies `predicate`.
    #[must_use]
    pub fn is_some_and(self, predicate: impl FnOnce(u64) -> bool) -> bool {
        match self {
            Self::None => false,
            Self::Through(seq) => predicate(seq),
        }
    }
}

impl PartialEq<Option<u64>> for AtomicBackfillSpan {
    fn eq(&self, other: &Option<u64>) -> bool {
        self.as_option() == *other
    }
}

impl PartialEq<AtomicBackfillSpan> for Option<u64> {
    fn eq(&self, other: &AtomicBackfillSpan) -> bool {
        *self == other.as_option()
    }
}

impl Serialize for AtomicBackfillSpan {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        match self {
            Self::None => serializer.serialize_none(),
            Self::Through(seq) => serializer.serialize_some(seq),
        }
    }
}

impl<'de> Deserialize<'de> for AtomicBackfillSpan {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        Ok(Self::from_option(Option::<u64>::deserialize(deserializer)?))
    }
}
