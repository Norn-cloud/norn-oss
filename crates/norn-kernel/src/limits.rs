use std::fmt;

use serde::{Deserialize, Serialize};

use crate::limits_core::{SliceLimitKind, SliceMeterCore, SliceRefusal};

pub use norn_ir::limit_profile::{
    DecideBudget, EnvelopeLimits, HelperLimits, LIMIT_PROFILE_HASH_PROFILE, LimitProfileRef,
    MemoryLimits, NORN_LIMITS_PROFILE_ID, NORN_LIMITS_V1_SHA256, NORN_LIMITS_V1_VERSION,
    ResourceLimitProfile, SliceLimits, TurnBudget, ValueBoundViolation, ValueLimits,
};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum IngressLimit {
    SliceBytes,
    SliceRecords,
    SliceRelationDepth,
    EnvelopeBytes,
}

impl fmt::Display for IngressLimit {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::SliceBytes => "slice bytes",
            Self::SliceRecords => "slice records",
            Self::SliceRelationDepth => "slice relation depth",
            Self::EnvelopeBytes => "envelope bytes",
        })
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, thiserror::Error)]
#[serde(deny_unknown_fields)]
#[error("{kind} limit exceeded: {actual} > {limit}")]
pub struct IngressLimitExceeded {
    pub kind: IngressLimit,
    pub limit: u64,
    pub actual: u64,
}

pub const fn check_envelope_bytes(
    limits: &EnvelopeLimits,
    serialized_bytes: u64,
) -> Result<(), IngressLimitExceeded> {
    if serialized_bytes > limits.max_output_bytes {
        return Err(IngressLimitExceeded {
            kind: IngressLimit::EnvelopeBytes,
            limit: limits.max_output_bytes,
            actual: serialized_bytes,
        });
    }
    Ok(())
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SliceMeter {
    core: SliceMeterCore,
    qualification_ceiling_bytes: u64,
}

impl SliceMeter {
    #[must_use]
    pub const fn new(limits: SliceLimits) -> Self {
        Self {
            core: SliceMeterCore::new(
                limits.max_records,
                limits.max_canonical_bytes,
                limits.max_relation_depth,
            ),
            qualification_ceiling_bytes: limits.qualification_ceiling_bytes,
        }
    }

    #[must_use]
    pub const fn for_profile(profile: &ResourceLimitProfile) -> Self {
        Self::new(profile.slice)
    }

    pub fn admit_record(
        &mut self,
        canonical_bytes: u64,
        relation_depth: u32,
    ) -> Result<(), IngressLimitExceeded> {
        self.core
            .admit_record(canonical_bytes, relation_depth)
            .map_err(slice_refusal)
    }

    #[must_use]
    pub const fn bytes(&self) -> u64 {
        self.core.bytes
    }

    #[must_use]
    pub const fn records(&self) -> u32 {
        self.core.records
    }

    #[must_use]
    pub const fn refused(&self) -> Option<IngressLimitExceeded> {
        match self.core.refused {
            Some(refused) => Some(slice_refusal(refused)),
            None => None,
        }
    }
}

const fn slice_refusal(refused: SliceRefusal) -> IngressLimitExceeded {
    IngressLimitExceeded {
        kind: match refused.kind {
            SliceLimitKind::Depth => IngressLimit::SliceRelationDepth,
            SliceLimitKind::Records => IngressLimit::SliceRecords,
            SliceLimitKind::Bytes => IngressLimit::SliceBytes,
        },
        limit: refused.limit,
        actual: refused.actual,
    }
}
