#![doc = " Ingress limits at the kernel boundary."]
#![doc = ""]
#![doc = " The limit values are one versioned [`ResourceLimitProfile`] (defined and"]
#![doc = " content-hashed in `norn-ir`; the shipped default is `norn.limits/1`). This"]
#![doc = " module holds the pure, cheap checks the kernel can apply today:"]
#![doc = ""]
#![doc = " - envelope counts (events, commands, timers) — enforced by"]
#![doc = "   [`step`](crate::step) against [`EnvelopeLimits`];"]
#![doc = " - envelope bytes — [`check_envelope_bytes`], called by the host on the bytes"]
#![doc = "   it serializes (the kernel is generic over event/command types and does"]
#![doc = "   not serialize them);"]
#![doc = " - the declared input slice — [`SliceMeter`], which a slice reader charges"]
#![doc = "   per record **while reading**, so an oversized slice is refused before it"]
#![doc = "   is assembled and before any `decide` runs."]
#![doc = ""]
#![doc = " A host can enforce caller-configured aggregate event/command/timer counts"]
#![doc = " with [`crate::TurnEnvelopeMeter`]. The limit profile does not define those"]
#![doc = " aggregate counts yet. Fuel calibration, whole-host turn budgeting, and"]
#![doc = " allocation metering remain qualification targets. Every number in the"]
#![doc = " shipped profile is a v1 target pending measurement."]

use std::fmt;

use serde::{Deserialize, Serialize};

use crate::limits_core::{SliceLimitKind, SliceMeterCore, SliceRefusal};

pub use norn_ir::limit_profile::{
    DecideBudget, EnvelopeLimits, HelperLimits, LIMIT_PROFILE_HASH_PROFILE, LimitProfileRef,
    MemoryLimits, NORN_LIMITS_PROFILE_ID, NORN_LIMITS_V1_SHA256, NORN_LIMITS_V1_VERSION,
    ResourceLimitProfile, SliceLimits, TurnBudget, ValueBoundViolation, ValueLimits,
};

#[doc = " Which ingress limit was exceeded."]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum IngressLimit {
    #[doc = " [`SliceLimits::max_canonical_bytes`]."]
    SliceBytes,
    #[doc = " [`SliceLimits::max_records`]."]
    SliceRecords,
    #[doc = " [`SliceLimits::max_relation_depth`]."]
    SliceRelationDepth,
    #[doc = " [`EnvelopeLimits::max_output_bytes`]."]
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

#[doc = " An input refused at the boundary: no decision ran, so there are no events"]
#[doc = " and no effects."]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, thiserror::Error)]
#[serde(deny_unknown_fields)]
#[error("{kind} limit exceeded: {actual} > {limit}")]
pub struct IngressLimitExceeded {
    #[doc = " Which limit."]
    pub kind: IngressLimit,
    #[doc = " The limit."]
    pub limit: u64,
    #[doc = " The value that would have been admitted (saturating)."]
    pub actual: u64,
}

#[doc = " Checks the serialized size of one decision envelope."]
#[doc = ""]
#[doc = " # Errors"]
#[doc = ""]
#[doc = " Returns [`IngressLimitExceeded`] with [`IngressLimit::EnvelopeBytes`] when"]
#[doc = " `serialized_bytes` exceeds [`EnvelopeLimits::max_output_bytes`]."]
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

#[doc = " Charges a declared input slice against [`SliceLimits`] while it is read."]
#[doc = ""]
#[doc = " The reader calls [`SliceMeter::admit_record`] **before** appending each"]
#[doc = " selected record. The first refusal is sticky: every later call returns the"]
#[doc = " same error, so a reader cannot resume past a limit. A refused slice must"]
#[doc = " not reach `decide`."]
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SliceMeter {
    core: SliceMeterCore,
    qualification_ceiling_bytes: u64,
}

impl SliceMeter {
    #[doc = " A meter for `limits` with nothing admitted."]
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

    #[doc = " A meter for the slice limits of `profile`."]
    #[must_use]
    pub const fn for_profile(profile: &ResourceLimitProfile) -> Self {
        Self::new(profile.slice)
    }

    #[doc = " Admits one record of `canonical_bytes` canonical input bytes reached at"]
    #[doc = " `relation_depth` (0 for a root record). Checks, in order: relation"]
    #[doc = " depth, record count, cumulative bytes. On refusal nothing is charged."]
    #[doc = ""]
    #[doc = " # Errors"]
    #[doc = ""]
    #[doc = " Returns the first exceeded limit, or the earlier refusal if the meter"]
    #[doc = " has already refused."]
    pub fn admit_record(
        &mut self,
        canonical_bytes: u64,
        relation_depth: u32,
    ) -> Result<(), IngressLimitExceeded> {
        self.core
            .admit_record(canonical_bytes, relation_depth)
            .map_err(slice_refusal)
    }

    #[doc = " Canonical bytes admitted so far."]
    #[must_use]
    pub const fn bytes(&self) -> u64 {
        self.core.bytes
    }

    #[doc = " Records admitted so far."]
    #[must_use]
    pub const fn records(&self) -> u32 {
        self.core.records
    }

    #[doc = " The refusal, if the meter has refused."]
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
