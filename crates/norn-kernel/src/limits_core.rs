#![doc = " Scalar admission and accounting for a declared input slice."]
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

#[cfg(verus_keep_ghost)]
verus! {
    #[verifier::verify]
    impl SliceMeterCore {
        spec fn wf(self) -> bool {
            self.records <= self.max_records && self.bytes <= self.max_bytes
        }

        spec fn admits(self, canonical_bytes: u64, depth: u32) -> bool {
            self.refused is None
                && depth <= self.max_depth
                && self.records as int + 1 <= self.max_records as int
                && self.bytes as int + canonical_bytes as int <= self.max_bytes as int
        }

        spec fn keeps_refusal(self, next: Self, result: Result<(), SliceRefusal>) -> bool {
            self.refused matches Some(first) ==> result == Err(first)
                && next.refused == self.refused
        }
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
