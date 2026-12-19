#![deny(clippy::default_numeric_fallback)]

#[cfg(verus_keep_ghost)]
use vstd::prelude::*;

#[cfg(verus_keep_ghost)]
verus! {
    spec fn watermark_admissible_spec(adopted_through: i64, current_seq: i64) -> bool {
        adopted_through >= 0 && current_seq >= 0 && adopted_through <= current_seq
    }

    #[verifier::verify]
    proof fn watermark_is_bounded(adopted_through: i64, current_seq: i64)
        ensures
            watermark_admissible_spec(adopted_through, current_seq)
                ==> adopted_through <= current_seq,
            adopted_through > current_seq
                ==> !watermark_admissible_spec(adopted_through, current_seq),
    {}

    spec fn legacy_sparse_allowed_spec(
        commit_seq: i64,
        adopted_through: i64,
        current_seq: i64,
        has_marking_slots: bool,
    ) -> bool {
        commit_seq >= 0 && commit_seq <= adopted_through
            && watermark_admissible_spec(adopted_through, current_seq)
            && !has_marking_slots
    }

    #[verifier::verify]
    proof fn sparse_admission_is_legacy_and_unclassified(
        commit_seq: i64,
        adopted_through: i64,
        current_seq: i64,
        has_marking_slots: bool,
    )
        ensures
            legacy_sparse_allowed_spec(
                commit_seq,
                adopted_through,
                current_seq,
                has_marking_slots,
            )
                ==> commit_seq <= adopted_through && adopted_through <= current_seq
                    && !has_marking_slots,
            commit_seq > adopted_through
                ==> !legacy_sparse_allowed_spec(commit_seq, adopted_through, current_seq, has_marking_slots),
            adopted_through > current_seq
                ==> !legacy_sparse_allowed_spec(commit_seq, adopted_through, current_seq, has_marking_slots),
            has_marking_slots
                ==> !legacy_sparse_allowed_spec(commit_seq, adopted_through, current_seq, has_marking_slots),
    {}
}

#[cfg_attr(verus_keep_ghost, verus_spec(r => ensures
    r == watermark_admissible_spec(adopted_through, current_seq),
))]
pub(crate) const fn watermark_admissible(adopted_through: i64, current_seq: i64) -> bool {
    adopted_through >= 0 && current_seq >= 0 && adopted_through <= current_seq
}

#[cfg_attr(verus_keep_ghost, verus_spec(r => ensures
    r == legacy_sparse_allowed_spec(commit_seq, adopted_through, current_seq, has_marking_slots),
))]
pub(crate) const fn legacy_sparse_allowed(
    commit_seq: i64,
    adopted_through: i64,
    current_seq: i64,
    has_marking_slots: bool,
) -> bool {
    commit_seq >= 0
        && commit_seq <= adopted_through
        && watermark_admissible(adopted_through, current_seq)
        && !has_marking_slots
}
