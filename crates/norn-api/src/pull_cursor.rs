//! Durable pull checkpoints carried by the atomic page-capture transaction.

use serde::{Deserialize, Serialize};

use super::Watermark;

/// Capture position tied to the bound source configuration.
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct BoundCursor<'a> {
    pub(crate) binding: String,
    #[serde(borrow)]
    pub(crate) cursor: &'a serde_json::value::RawValue,
}

impl BoundCursor<'_> {
    pub(crate) fn encode(binding: String, raw: &str) -> Result<String, serde_json::Error> {
        serde_json::to_string(&BoundCursor {
            binding,
            cursor: serde_json::from_str(raw)?,
        })
    }
}

impl super::CursorAdvance {
    pub(crate) fn bound_json(&self, binding: &str) -> Result<String, serde_json::Error> {
        BoundCursor::encode(binding.to_owned(), &self.state.cursor_json()?)
    }
}

impl super::Pull {
    pub(crate) fn confirmed_cursor_json(
        &self,
        advance: &super::CursorAdvance,
    ) -> Result<String, serde_json::Error> {
        advance.bound_json(&self.profile_id)
    }
}

/// Durable position of a feed. The committed variant retains the original
/// watermark encoding, so an existing cell can resume without a migration.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum SourceCursor {
    Committed(Watermark),
    Continuing(CursorContinuation),
}

/// Checkpoint for an incomplete provider cursor traversal.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(crate) struct CursorContinuation {
    pub(super) profile_id: String,
    pub(super) committed_page: u64,
    pub(super) provider_cursor: String,
    pub(super) starting: Start,
    pub(super) greatest_version: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) enum Start {
    Initial,
    Watermark(Watermark),
}

impl SourceCursor {
    pub(crate) fn from_cursor_json(raw: &str) -> Result<Self, serde_json::Error> {
        serde_json::from_str::<CursorContinuation>(raw)
            .map(Self::Continuing)
            .or_else(|_| serde_json::from_str::<Watermark>(raw).map(Self::Committed))
    }

    pub(crate) const fn watermark(&self) -> Option<&Watermark> {
        match self {
            Self::Committed(watermark) => Some(watermark),
            Self::Continuing(continuation) => match &continuation.starting {
                Start::Initial => None,
                Start::Watermark(watermark) => Some(watermark),
            },
        }
    }

    pub(crate) fn cursor_json(&self) -> Result<String, serde_json::Error> {
        match self {
            Self::Committed(watermark) => watermark.cursor_json(),
            Self::Continuing(continuation) => serde_json::to_string(continuation),
        }
    }
}
