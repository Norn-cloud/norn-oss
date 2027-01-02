use std::fmt;

use norn_checker::{ENGINE_DOWNGRADE, ENGINE_UNKNOWN_VERSION, ENGINE_UPGRADE_UNSUPPORTED};
use serde::{Deserialize, Serialize};

use crate::limits_core::{
    EngineWindow, EnvelopeBoundRefusal, ReleaseAdmission, ReleaseRejection, SliceLimitKind,
    SliceMeterCore, SliceRefusal, StoredStamp, admit_engine_release, check_envelope_bound,
    order_engine_storage,
};

pub use norn_ir::limit_profile::{
    DecideBudget, EnvelopeLimits, HelperLimits, LIMIT_PROFILE_HASH_PROFILE, LimitProfileRef,
    MemoryLimits, NORN_LIMITS_PROFILE_ID, NORN_LIMITS_V1_SHA256, NORN_LIMITS_V1_VERSION,
    ResourceLimitProfile, SliceLimits, TurnBudget, ValueBoundViolation, ValueLimits,
};

pub const MAX_LIST_EDGES: usize = 10_000;
pub const MAX_LIST_KEY_BYTES: u64 = 1_048_576;

pub const ENGINE_STAMP_FORMAT: &str = "norn.cell.engine/1";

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
    match check_envelope_bound(limits.max_output_bytes, serialized_bytes) {
        Ok(()) => Ok(()),
        Err(EnvelopeBoundRefusal { limit, actual }) => Err(IngressLimitExceeded {
            kind: IngressLimit::EnvelopeBytes,
            limit,
            actual,
        }),
    }
}

#[doc = r"```compile_fail,E0451
use norn_kernel::limits::SliceMeter;
fn missing<T>() -> T { unreachable!() }
fn forge() -> SliceMeter {
    SliceMeter {
        core: missing(),
        qualification_ceiling_bytes: 0,
    }
}
```"]
#[doc = r"```compile_fail,E0616
use norn_kernel::limits::SliceMeter;
fn tamper(mut meter: SliceMeter) {
    meter.qualification_ceiling_bytes = u64::MAX;
}
```"]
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

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct EngineReleaseWindow {
    pub storage: u32,
    pub reads_through: u32,
    pub upgrades_from: u32,
}

impl EngineReleaseWindow {
    const fn to_core(self) -> EngineWindow {
        EngineWindow {
            storage: self.storage,
            reads_through: self.reads_through,
            upgrades_from: self.upgrades_from,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StoredReleaseStamp<'a> {
    Fresh,
    Unstamped,
    Stamped { format: &'a str, storage: u32 },
}

impl<'a> StoredReleaseStamp<'a> {
    const fn to_core(self) -> StoredStamp<'a> {
        match self {
            Self::Fresh => StoredStamp::Fresh,
            Self::Unstamped => StoredStamp::Unstamped,
            Self::Stamped { format, storage } => StoredStamp::Stamped { format, storage },
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ReleaseAdmissionKind {
    Fresh,
    Current,
    Upgrade { from: u32 },
}

const fn map_release_admission(admission: ReleaseAdmission) -> ReleaseAdmissionKind {
    match admission {
        ReleaseAdmission::Fresh => ReleaseAdmissionKind::Fresh,
        ReleaseAdmission::Current => ReleaseAdmissionKind::Current,
        ReleaseAdmission::Upgrade { from } => ReleaseAdmissionKind::Upgrade { from },
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, thiserror::Error)]
pub enum ReleaseCompatibilityError {
    #[error("engine release window is invalid")]
    InvalidEngineWindow,
    #[error("stored engine version is unknown or malformed")]
    UnknownVersion,
    #[error("engine downgrade: cell {cell} > reads_through {reads_through}")]
    Downgrade { cell: u32, reads_through: u32 },
    #[error("engine upgrade unsupported: cell {cell} < storage {engine_storage}")]
    UpgradeUnsupported { cell: u32, engine_storage: u32 },
}

impl ReleaseCompatibilityError {
    #[must_use]
    pub const fn diagnostic_code(self) -> &'static str {
        match self {
            Self::InvalidEngineWindow | Self::UnknownVersion => ENGINE_UNKNOWN_VERSION,
            Self::Downgrade { .. } => ENGINE_DOWNGRADE,
            Self::UpgradeUnsupported { .. } => ENGINE_UPGRADE_UNSUPPORTED,
        }
    }
}

const fn map_release_rejection(rejection: ReleaseRejection) -> ReleaseCompatibilityError {
    match rejection {
        ReleaseRejection::InvalidEngineWindow => ReleaseCompatibilityError::InvalidEngineWindow,
        ReleaseRejection::UnknownVersion => ReleaseCompatibilityError::UnknownVersion,
        ReleaseRejection::Downgrade {
            cell,
            reads_through,
        } => ReleaseCompatibilityError::Downgrade {
            cell,
            reads_through,
        },
        ReleaseRejection::UpgradeUnsupported {
            cell,
            engine_storage,
        } => ReleaseCompatibilityError::UpgradeUnsupported {
            cell,
            engine_storage,
        },
    }
}

#[doc = r"```compile_fail,E0451
use norn_kernel::limits::{AdmittedEngineRelease, ReleaseAdmissionKind};
fn forge() -> AdmittedEngineRelease {
    AdmittedEngineRelease {
        admission: ReleaseAdmissionKind::Current,
    }
}
```"]
#[doc = r"```compile_fail,E0616
use norn_kernel::limits::{AdmittedEngineRelease, ReleaseAdmissionKind};
fn tamper(mut admitted: AdmittedEngineRelease) {
    admitted.admission = ReleaseAdmissionKind::Fresh;
}
```"]
#[must_use]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct AdmittedEngineRelease {
    admission: ReleaseAdmissionKind,
}

impl AdmittedEngineRelease {
    pub const fn order(
        cell: u32,
        engine: EngineReleaseWindow,
    ) -> Result<Self, ReleaseCompatibilityError> {
        match order_engine_storage(cell, engine.to_core()) {
            Ok(admission) => Ok(Self {
                admission: map_release_admission(admission),
            }),
            Err(rejection) => Err(map_release_rejection(rejection)),
        }
    }

    pub fn admit(
        stored: StoredReleaseStamp<'_>,
        engine: EngineReleaseWindow,
    ) -> Result<Self, ReleaseCompatibilityError> {
        let admission = admit_engine_release(stored.to_core(), engine.to_core())
            .map_err(map_release_rejection)?;
        Ok(Self {
            admission: map_release_admission(admission),
        })
    }

    #[must_use]
    pub const fn admission(self) -> ReleaseAdmissionKind {
        self.admission
    }
}

#[cfg(test)]
mod tests {
    use norn_testkit::hegel::{Hegel, generators as gs};

    use super::*;

    #[test]
    fn admitted_engine_release_agrees_with_window_order() {
        Hegel::new(|tc| {
            let upgrades_from = tc.draw(gs::integers::<u32>().min_value(1).max_value(20));
            let storage_delta = tc.draw(gs::integers::<u32>().max_value(10));
            let reads_delta = tc.draw(gs::integers::<u32>().max_value(10));
            let storage = upgrades_from.saturating_add(storage_delta);
            let reads_through = storage.saturating_add(reads_delta);
            let window = EngineReleaseWindow {
                storage,
                reads_through,
                upgrades_from,
            };
            let cell = tc.draw(gs::integers::<u32>().max_value(45));

            let ordered = AdmittedEngineRelease::order(cell, window);
            if cell == 0 {
                assert!(
                    matches!(ordered, Err(ReleaseCompatibilityError::UnknownVersion)),
                    "zero storage version must be refused"
                );
            } else if cell > reads_through {
                assert_eq!(
                    ordered,
                    Err(ReleaseCompatibilityError::Downgrade {
                        cell,
                        reads_through,
                    }),
                    "engine downgrade must be refused"
                );
                assert_eq!(ordered.unwrap_err().diagnostic_code(), ENGINE_DOWNGRADE);
            } else if cell < upgrades_from {
                assert_eq!(
                    ordered,
                    Err(ReleaseCompatibilityError::UpgradeUnsupported {
                        cell,
                        engine_storage: storage,
                    }),
                    "unsupported engine upgrade must be refused"
                );
                assert_eq!(
                    ordered.unwrap_err().diagnostic_code(),
                    ENGINE_UPGRADE_UNSUPPORTED
                );
            } else if cell >= storage {
                assert_eq!(
                    ordered.expect("compatible storage admits").admission(),
                    ReleaseAdmissionKind::Current
                );
            } else {
                assert_eq!(
                    ordered.expect("supported upgrade admits").admission(),
                    ReleaseAdmissionKind::Upgrade { from: cell }
                );
            }

            assert_eq!(
                AdmittedEngineRelease::admit(StoredReleaseStamp::Fresh, window)
                    .expect("fresh store admits")
                    .admission(),
                ReleaseAdmissionKind::Fresh
            );
            assert_eq!(
                AdmittedEngineRelease::admit(
                    StoredReleaseStamp::Stamped {
                        format: ENGINE_STAMP_FORMAT,
                        storage: cell,
                    },
                    window,
                ),
                ordered
            );
            let bad_format = AdmittedEngineRelease::admit(
                StoredReleaseStamp::Stamped {
                    format: "norn.cell.engine/0",
                    storage,
                },
                window,
            );
            assert_eq!(
                bad_format,
                Err(ReleaseCompatibilityError::UnknownVersion),
                "unknown stamp format must be refused"
            );
            assert_eq!(
                bad_format.unwrap_err().diagnostic_code(),
                ENGINE_UNKNOWN_VERSION
            );

            let invalid_window = EngineReleaseWindow {
                storage,
                reads_through: storage.saturating_sub(1),
                upgrades_from,
            };
            assert_eq!(
                AdmittedEngineRelease::order(storage, invalid_window),
                Err(ReleaseCompatibilityError::InvalidEngineWindow),
                "invalid engine release window must be refused"
            );
            let newer = reads_through.saturating_add(1);
            assert_eq!(
                AdmittedEngineRelease::order(newer, window),
                Err(ReleaseCompatibilityError::Downgrade {
                    cell: newer,
                    reads_through,
                }),
                "engine downgrade must be refused"
            );
        })
        .settings(norn_testkit::hegel_settings(128))
        .run();
    }

    #[test]
    fn envelope_bytes_and_slice_meter_enforce_bounds_and_sticky_refusal() {
        Hegel::new(|tc| {
            let max_output_bytes = tc.draw(gs::integers::<u64>().max_value(10_000));
            let serialized_bytes = tc.draw(gs::integers::<u64>().max_value(20_000));
            let limits = EnvelopeLimits {
                max_output_bytes,
                ..EnvelopeLimits::V1
            };
            let check = check_envelope_bytes(&limits, serialized_bytes);
            if serialized_bytes <= max_output_bytes {
                assert_eq!(check, Ok(()), "envelope within bound must admit");
            } else {
                assert_eq!(
                    check,
                    Err(IngressLimitExceeded {
                        kind: IngressLimit::EnvelopeBytes,
                        limit: max_output_bytes,
                        actual: serialized_bytes,
                    }),
                    "oversized envelope must be refused"
                );
            }
            let over_bytes = max_output_bytes.saturating_add(1);
            assert_eq!(
                check_envelope_bytes(&limits, over_bytes),
                Err(IngressLimitExceeded {
                    kind: IngressLimit::EnvelopeBytes,
                    limit: max_output_bytes,
                    actual: over_bytes,
                }),
                "oversized envelope must be refused"
            );

            let max_records = tc.draw(gs::integers::<u32>().min_value(1).max_value(8));
            let max_canonical_bytes = tc.draw(gs::integers::<u64>().min_value(1).max_value(1_000));
            let max_relation_depth = tc.draw(gs::integers::<u32>().max_value(4));
            let mut meter = SliceMeter::new(SliceLimits {
                max_records,
                max_canonical_bytes,
                max_relation_depth,
                qualification_ceiling_bytes: max_canonical_bytes,
            });
            let steps = tc.draw(gs::integers::<usize>().min_value(1).max_value(12));
            let mut expected_records = 0_u32;
            let mut expected_bytes = 0_u64;
            let mut latched = false;
            for _ in 0..steps {
                let bytes = tc.draw(gs::integers::<u64>().max_value(600));
                let depth = tc.draw(gs::integers::<u32>().max_value(6));
                let res = meter.admit_record(bytes, depth);
                let next_bytes = expected_bytes.checked_add(bytes);
                let fits = !latched
                    && depth <= max_relation_depth
                    && expected_records < max_records
                    && next_bytes.is_some_and(|total| total <= max_canonical_bytes);
                if fits {
                    assert!(res.is_ok(), "slice record within bounds must admit");
                    expected_records = expected_records.saturating_add(1);
                    expected_bytes = next_bytes.expect("checked_add succeeded");
                } else {
                    assert!(res.is_err(), "slice record violating bounds must refuse");
                    latched = true;
                }
                assert_eq!(meter.records(), expected_records);
                assert_eq!(meter.bytes(), expected_bytes);
                assert_eq!(meter.refused().is_some(), latched);
            }
        })
        .settings(norn_testkit::hegel_settings(128))
        .run();
    }
}
