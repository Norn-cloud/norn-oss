#![deny(clippy::default_numeric_fallback)]

#[cfg(verus_keep_ghost)]
use vstd::prelude::*;

#[cfg_attr(not(verus_keep_ghost), derive(Debug, PartialEq, Eq))]
#[derive(Clone, Copy)]
#[cfg_attr(verus_keep_ghost, verus_verify)]
pub(crate) enum SliceLimitKind {
    Depth,
    Records,
    Bytes,
}

#[cfg_attr(not(verus_keep_ghost), derive(Debug, PartialEq, Eq))]
#[derive(Clone, Copy)]
#[cfg_attr(verus_keep_ghost, verus_verify)]
pub(crate) struct SliceRefusal {
    pub(crate) kind: SliceLimitKind,
    pub(crate) limit: u64,
    pub(crate) actual: u64,
}

#[cfg_attr(not(verus_keep_ghost), derive(Debug, Clone, PartialEq, Eq))]
#[cfg_attr(verus_keep_ghost, verus_verify)]
pub(crate) struct SliceMeterCore {
    pub(crate) max_records: u32,
    pub(crate) max_bytes: u64,
    pub(crate) max_depth: u32,
    pub(crate) records: u32,
    pub(crate) bytes: u64,
    pub(crate) refused: Option<SliceRefusal>,
}

#[cfg_attr(not(verus_keep_ghost), derive(Debug, PartialEq, Eq, Hash))]
#[derive(Clone, Copy)]
#[cfg_attr(verus_keep_ghost, verus_verify)]
pub(crate) struct EngineWindow {
    pub(crate) storage: u32,
    pub(crate) reads_through: u32,
    pub(crate) upgrades_from: u32,
}

#[cfg_attr(not(verus_keep_ghost), derive(Debug, PartialEq, Eq))]
#[derive(Clone, Copy)]
#[cfg_attr(verus_keep_ghost, verus_verify)]
pub(crate) enum StoredStamp<'a> {
    Fresh,
    Unstamped,
    Stamped { format: &'a str, storage: u32 },
}

#[cfg_attr(not(verus_keep_ghost), derive(Debug, PartialEq, Eq, Hash))]
#[derive(Clone, Copy)]
#[cfg_attr(verus_keep_ghost, verus_verify)]
pub(crate) enum ReleaseAdmission {
    Fresh,
    Current,
    Upgrade { from: u32 },
}

#[cfg_attr(not(verus_keep_ghost), derive(Debug, PartialEq, Eq, Hash))]
#[derive(Clone, Copy)]
#[cfg_attr(verus_keep_ghost, verus_verify)]
pub(crate) enum ReleaseRejection {
    InvalidEngineWindow,
    UnknownVersion,
    Downgrade { cell: u32, reads_through: u32 },
    UpgradeUnsupported { cell: u32, engine_storage: u32 },
}

#[cfg_attr(not(verus_keep_ghost), derive(Debug, PartialEq, Eq, Hash))]
#[derive(Clone, Copy)]
#[cfg_attr(verus_keep_ghost, verus_verify)]
pub(crate) struct EnvelopeBoundRefusal {
    pub(crate) limit: u64,
    pub(crate) actual: u64,
}

#[cfg(verus_keep_ghost)]
verus! {
    #[verifier::verify]
    impl SliceMeterCore {
        pub open(crate) spec fn wf(self) -> bool {
            self.records <= self.max_records && self.bytes <= self.max_bytes
        }

        pub open(crate) spec fn admits(self, canonical_bytes: u64, depth: u32) -> bool {
            self.refused is None
                && depth <= self.max_depth
                && self.records as int + 1 <= self.max_records as int
                && self.bytes as int + canonical_bytes as int <= self.max_bytes as int
        }

        pub open(crate) spec fn keeps_refusal(self, next: Self, result: Result<(), SliceRefusal>) -> bool {
            self.refused matches Some(first) ==> result == Err(first)
                && next.refused == self.refused
        }
    }

    pub open(crate) spec fn engine_window_valid(engine: EngineWindow) -> bool {
        engine.upgrades_from > 0_u32
            && engine.upgrades_from <= engine.storage
            && engine.storage <= engine.reads_through
    }

    pub open(crate) spec fn storage_order_spec(
        cell: u32,
        engine: EngineWindow,
    ) -> Result<ReleaseAdmission, ReleaseRejection> {
        if !engine_window_valid(engine) {
            Err(ReleaseRejection::InvalidEngineWindow)
        } else if cell == 0_u32 {
            Err(ReleaseRejection::UnknownVersion)
        } else if cell > engine.reads_through {
            Err(ReleaseRejection::Downgrade {
                cell,
                reads_through: engine.reads_through,
            })
        } else if cell < engine.upgrades_from {
            Err(ReleaseRejection::UpgradeUnsupported {
                cell,
                engine_storage: engine.storage,
            })
        } else if cell >= engine.storage {
            Ok(ReleaseAdmission::Current)
        } else {
            Ok(ReleaseAdmission::Upgrade { from: cell })
        }
    }

    pub open(crate) spec fn admit_release_spec(
        stored: StoredStamp,
        engine: EngineWindow,
    ) -> Result<ReleaseAdmission, ReleaseRejection> {
        if !engine_window_valid(engine) {
            Err(ReleaseRejection::InvalidEngineWindow)
        } else {
            match stored {
                StoredStamp::Fresh => Ok(ReleaseAdmission::Fresh),
                StoredStamp::Unstamped => storage_order_spec(1_u32, engine),
                StoredStamp::Stamped { format, storage } => {
                    if format@ != "norn.cell.engine/1"@ || storage == 0_u32 {
                        Err(ReleaseRejection::UnknownVersion)
                    } else {
                        storage_order_spec(storage, engine)
                    }
                }
            }
        }
    }

    pub open spec fn envelope_bound_admits(
        max_output_bytes: u64,
        serialized_bytes: u64,
    ) -> bool {
        serialized_bytes <= max_output_bytes
    }

    #[verifier::verify]
    proof fn refused_slice_stays_refused(
        state: SliceMeterCore,
        next: SliceMeterCore,
        later: SliceMeterCore,
        result: Result<(), SliceRefusal>,
        retry: Result<(), SliceRefusal>,
    )
        requires
            state.refused is Some,
            state.keeps_refusal(next, result),
            next.keeps_refusal(later, retry),
        ensures
            state.refused matches Some(first) ==> result == Err(first) && retry == Err(first),
            later.refused == state.refused,
    {}

    #[verifier::verify]
    proof fn slice_overflow_refuses(
        state: SliceMeterCore, canonical_bytes: u64, depth: u32, result: Result<(), SliceRefusal>,
    )
        requires (result is Ok) == state.admits(canonical_bytes, depth),
        ensures
            state.records == u32::MAX ==> result is Err,
            state.bytes as int + canonical_bytes as int > u64::MAX as int ==> result is Err,
    {}

    #[verifier::verify]
    pub(crate) proof fn release_window_upgrade_invalidates_older_storage(
        before: EngineWindow,
        after: EngineWindow,
        cell: u32,
    )
        requires
            storage_order_spec(cell, before) is Ok,
            after.upgrades_from > cell || after.reads_through < cell,
        ensures
            storage_order_spec(cell, after) is Err,
    {}
}

#[cfg_attr(verus_keep_ghost, verus_spec(r => ensures
    r == storage_order_spec(cell, engine),
))]
pub(crate) const fn order_engine_storage(
    cell: u32,
    engine: EngineWindow,
) -> Result<ReleaseAdmission, ReleaseRejection> {
    if engine.upgrades_from == 0_u32
        || engine.upgrades_from > engine.storage
        || engine.storage > engine.reads_through
    {
        return Err(ReleaseRejection::InvalidEngineWindow);
    }
    if cell == 0_u32 {
        return Err(ReleaseRejection::UnknownVersion);
    }
    if cell > engine.reads_through {
        return Err(ReleaseRejection::Downgrade {
            cell,
            reads_through: engine.reads_through,
        });
    }
    if cell < engine.upgrades_from {
        return Err(ReleaseRejection::UpgradeUnsupported {
            cell,
            engine_storage: engine.storage,
        });
    }
    if cell >= engine.storage {
        Ok(ReleaseAdmission::Current)
    } else {
        Ok(ReleaseAdmission::Upgrade { from: cell })
    }
}

#[cfg_attr(verus_keep_ghost, verus_spec(r => ensures
    r == admit_release_spec(stored, engine),
))]
pub(crate) fn admit_engine_release(
    stored: StoredStamp<'_>,
    engine: EngineWindow,
) -> Result<ReleaseAdmission, ReleaseRejection> {
    if engine.upgrades_from == 0_u32
        || engine.upgrades_from > engine.storage
        || engine.storage > engine.reads_through
    {
        return Err(ReleaseRejection::InvalidEngineWindow);
    }
    match stored {
        StoredStamp::Fresh => Ok(ReleaseAdmission::Fresh),
        StoredStamp::Unstamped => order_engine_storage(1_u32, engine),
        StoredStamp::Stamped { format, storage } => {
            if format != "norn.cell.engine/1" || storage == 0_u32 {
                return Err(ReleaseRejection::UnknownVersion);
            }
            order_engine_storage(storage, engine)
        }
    }
}

#[cfg_attr(verus_keep_ghost, verus_spec(r => ensures
    (r is Ok) == envelope_bound_admits(max_output_bytes, serialized_bytes),
    r matches Err(refused) ==> refused.limit == max_output_bytes && refused.actual == serialized_bytes
        && serialized_bytes > max_output_bytes,
))]
pub(crate) const fn check_envelope_bound(
    max_output_bytes: u64,
    serialized_bytes: u64,
) -> Result<(), EnvelopeBoundRefusal> {
    if serialized_bytes > max_output_bytes {
        return Err(EnvelopeBoundRefusal {
            limit: max_output_bytes,
            actual: serialized_bytes,
        });
    }
    Ok(())
}

#[cfg_attr(verus_keep_ghost, verus_verify)]
impl SliceMeterCore {
    #[cfg_attr(verus_keep_ghost, verus_spec(r => ensures
        r.wf(), r.max_records == max_records, r.max_bytes == max_bytes, r.max_depth == max_depth,
        r.records == 0, r.bytes == 0, r.refused is None,
    ))]
    pub(crate) const fn new(max_records: u32, max_bytes: u64, max_depth: u32) -> Self {
        Self {
            max_records,
            max_bytes,
            max_depth,
            records: 0,
            bytes: 0,
            refused: None,
        }
    }

    #[cfg_attr(verus_keep_ghost, verus_spec(r =>
        requires old(self).wf(),
        ensures
            final(self).wf(),
            final(self).max_records == old(self).max_records,
            final(self).max_bytes == old(self).max_bytes,
            final(self).max_depth == old(self).max_depth,
            (r is Ok) == old(self).admits(canonical_bytes, depth),
            r is Ok ==> final(self).records as int == old(self).records as int + 1
                && final(self).bytes as int == old(self).bytes as int + canonical_bytes as int
                && final(self).refused is None,
            r matches Err(refused) ==> final(self).records == old(self).records
                && final(self).bytes == old(self).bytes && final(self).refused == Some(refused),
            old(self).keeps_refusal(*final(self), r),
    ))]
    pub(crate) fn admit_record(
        &mut self,
        canonical_bytes: u64,
        depth: u32,
    ) -> Result<(), SliceRefusal> {
        if let Some(refused) = self.refused {
            return Err(refused);
        }
        let refused = if depth > self.max_depth {
            SliceRefusal {
                kind: SliceLimitKind::Depth,
                limit: u64::from(self.max_depth),
                actual: u64::from(depth),
            }
        } else if self.records >= self.max_records {
            SliceRefusal {
                kind: SliceLimitKind::Records,
                limit: u64::from(self.max_records),
                actual: u64::from(self.records).saturating_add(1),
            }
        } else {
            let actual = match self.bytes.checked_add(canonical_bytes) {
                Some(bytes) if bytes <= self.max_bytes => {
                    self.records = self.records.saturating_add(1);
                    self.bytes = bytes;
                    return Ok(());
                }
                Some(bytes) => bytes,
                None => u64::MAX,
            };
            SliceRefusal {
                kind: SliceLimitKind::Bytes,
                limit: self.max_bytes,
                actual,
            }
        };
        self.refused = Some(refused);
        Err(refused)
    }
}
