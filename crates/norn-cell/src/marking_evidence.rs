#![deny(clippy::default_numeric_fallback)]

#[cfg(verus_keep_ghost)]
use vstd::prelude::*;

#[cfg_attr(verus_keep_ghost, verus_verify)]
pub(crate) struct Snapshot {
    version: i64,
    remaining: usize,
}

#[cfg(verus_keep_ghost)]
verus! {
    pub(crate) type Slot = (i64, bool);

    impl Snapshot {
        pub(crate) closed spec fn revision(&self) -> i64 { self.version }
        pub(crate) closed spec fn slots_left(&self) -> int { self.remaining as int }
    }

    pub(crate) closed spec fn advance(version: i64, left: int, slot: Slot) -> Option<int> {
        if slot.0 != version || (slot.1 && left == 0) {
            None
        } else {
            Some(if slot.1 { left - 1 } else { left })
        }
    }

    pub(crate) closed spec fn complete_read(version: i64, left: int, slots: Seq<Slot>) -> bool
        decreases slots.len(),
    {
        if slots.len() == 0 {
            left == 0
        } else {
            match advance(version, left, slots[0]) {
                None => false,
                Some(next) => complete_read(version, next, slots.drop_first()),
            }
        }
    }

    #[verifier::verify]
    pub(crate) proof fn read_head(version: i64, left: int, slots: Seq<Slot>)
        ensures complete_read(version, left, slots) == if slots.len() == 0 {
            left == 0
        } else {
            match advance(version, left, slots[0]) {
                None => false,
                Some(next) => complete_read(version, next, slots.drop_first()),
            }
        },
    {}

    pub(crate) closed spec fn occupied(slots: Seq<Slot>) -> nat
        decreases slots.len(),
    {
        if slots.len() == 0 {
            0
        } else {
            (if slots[0].1 { 1nat } else { 0nat }) + occupied(slots.drop_first())
        }
    }

    pub(crate) closed spec fn same_revision(version: i64, slots: Seq<Slot>) -> bool
        decreases slots.len(),
    {
        slots.len() == 0 || (slots[0].0 == version && same_revision(version, slots.drop_first()))
    }

    #[verifier::verify]
    pub(crate) proof fn complete_read_iff_exact_revision_and_count(version: i64, left: int, slots: Seq<Slot>)
        requires left >= 0,
        ensures complete_read(version, left, slots) <==>
            same_revision(version, slots) && occupied(slots) == left,
        decreases slots.len(),
    {
        if slots.len() > 0 {
            if let Some(next) = advance(version, left, slots[0]) {
                assert(next >= 0);
                complete_read_iff_exact_revision_and_count(version, next, slots.drop_first());
            }
        }
    }

    pub(crate) closed spec fn watermark_admissible_spec(adopted_through: i64, current_seq: i64) -> bool {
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

    pub(crate) closed spec fn legacy_sparse_allowed_spec(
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

#[cfg_attr(verus_keep_ghost, verus_verify)]
impl Snapshot {
    #[cfg_attr(verus_keep_ghost, verus_spec(r => ensures
        (r is Some) == (expected > 0 && recorded == expected),
        r matches Some(s) ==> s.revision() == expected && s.slots_left() == count,
    ))]
    pub(crate) const fn bind_snapshot(expected: i64, recorded: i64, count: usize) -> Option<Self> {
        if expected > 0 && recorded == expected {
            Some(Self {
                version: expected,
                remaining: count,
            })
        } else {
            None
        }
    }

    #[cfg_attr(verus_keep_ghost, verus_spec(r => ensures
        r matches Some(s) ==> s.revision() == self.revision()
            && advance(self.revision(), self.slots_left(), (version, nonempty)) == Some(s.slots_left()),
        (r is None) == (advance(self.revision(), self.slots_left(), (version, nonempty)) is None),
    ))]
    pub(crate) const fn accept_slot(self, version: i64, nonempty: bool) -> Option<Self> {
        if version != self.version {
            return None;
        }
        if !nonempty {
            return Some(self);
        }
        match self.remaining.checked_sub(1_usize) {
            Some(remaining) => Some(Self {
                version: self.version,
                remaining,
            }),
            None => None,
        }
    }

    #[cfg_attr(verus_keep_ghost, verus_spec(r => ensures r == (self.slots_left() == 0)))]
    pub(crate) const fn is_complete(&self) -> bool {
        self.remaining == 0
    }
}
