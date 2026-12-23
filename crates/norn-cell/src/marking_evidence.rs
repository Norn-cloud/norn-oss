#![deny(clippy::default_numeric_fallback)]

#[cfg(verus_keep_ghost)]
use vstd::prelude::*;

#[derive(Clone, Copy)]
#[cfg_attr(verus_keep_ghost, verus_verify)]
pub(crate) struct EvidenceKey<'a> {
    pub(crate) world: &'a str,
    pub(crate) object_type: &'a str,
    pub(crate) id: &'a str,
    pub(crate) version: i64,
}

#[cfg_attr(verus_keep_ghost, verus_verify)]
pub(crate) struct Snapshot {
    version: i64,
    remaining: usize,
}

#[cfg(verus_keep_ghost)]
verus! {
    pub(crate) type Slot = (i64, bool);

    pub(crate) closed spec fn exact_fact(requested: EvidenceKey, stored: EvidenceKey) -> bool {
        requested.version > 0 && requested.version == stored.version
            && requested.world@ == stored.world@ && requested.object_type@ == stored.object_type@
            && requested.id@ == stored.id@
    }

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

    pub(crate) closed spec fn edited_count(count: int, was_present: bool, is_present: bool) -> int {
        count - (if was_present { 1int } else { 0int }) + (if is_present { 1int } else { 0int })
    }

    spec fn with_slot(version: i64, left: Seq<Slot>, present: bool, right: Seq<Slot>) -> Seq<Slot> {
        if present { left + seq![(version, true)] + right } else { left + right }
    }

    #[verifier::verify]
    proof fn slot_cardinality(version: i64, left: Seq<Slot>, present: bool, right: Seq<Slot>)
        ensures
            occupied(with_slot(version, left, present, right))
                == occupied(left) + (if present { 1nat } else { 0nat }) + occupied(right),
            same_revision(version, with_slot(version, left, present, right))
                == (same_revision(version, left) && same_revision(version, right)),
        decreases left.len(),
    {
        let rows = with_slot(version, left, present, right);
        if left.len() == 0 {
            if present {
                assert(rows[0] == (version, true));
                assert(rows.drop_first() =~= right);
            } else {
                assert(rows =~= right);
            }
        } else {
            slot_cardinality(version, left.drop_first(), present, right);
            assert(rows[0] == left[0]);
            assert(rows.drop_first() =~= with_slot(version, left.drop_first(), present, right));
        }
    }

    #[verifier::verify]
    proof fn slot_edit_preserves_complete_read(
        version: i64, left: Seq<Slot>, right: Seq<Slot>, was_present: bool, is_present: bool, count: int,
    )
        requires count >= 0, complete_read(version, count, with_slot(version, left, was_present, right)),
        ensures
            edited_count(count, was_present, is_present) >= 0,
            forall |expected: int| expected >= 0 ==>
                (complete_read(version, expected, with_slot(version, left, is_present, right))
                    <==> expected == edited_count(count, was_present, is_present)),
    {
        let old_rows = with_slot(version, left, was_present, right);
        let new_rows = with_slot(version, left, is_present, right);
        complete_read_iff_exact_revision_and_count(version, count, old_rows);
        slot_cardinality(version, left, was_present, right);
        slot_cardinality(version, left, is_present, right);
        assert(occupied(new_rows) == edited_count(count, was_present, is_present));
        assert(same_revision(version, new_rows));
        assert forall |expected: int| expected >= 0 implies
            (complete_read(version, expected, new_rows)
                <==> expected == edited_count(count, was_present, is_present)) by {
            complete_read_iff_exact_revision_and_count(version, expected, new_rows);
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
    (r is Some) == (expected > 0 && recorded == expected && count >= 0
        && (!was_present || count > 0) && edited_count(count as int, was_present, is_present) <= i64::MAX),
    r matches Some(next) ==> next >= 0 && next as int == edited_count(count as int, was_present, is_present),
))]
pub(crate) const fn slot_count_after(
    expected: i64,
    recorded: i64,
    count: i64,
    was_present: bool,
    is_present: bool,
) -> Option<i64> {
    if expected <= 0 || recorded != expected || count < 0 || (was_present && count == 0) {
        return None;
    }
    match (was_present, is_present) {
        (false, true) => count.checked_add(1_i64),
        (true, false) => count.checked_sub(1_i64),
        (true, true) | (false, false) => Some(count),
    }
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

#[cfg_attr(verus_keep_ghost, verus_spec(r => ensures
    r >= held && r >= needed && (r == held || r == needed),
))]
pub(crate) const fn raised_version(held: u32, needed: u32) -> u32 {
    if held < needed { needed } else { held }
}

#[cfg_attr(verus_keep_ghost, verus_spec(r => ensures
    r == exact_fact(requested, stored),
))]
pub(crate) fn same_fact(requested: EvidenceKey<'_>, stored: EvidenceKey<'_>) -> bool {
    requested.version > 0
        && requested.version == stored.version
        && requested.world == stored.world
        && requested.object_type == stored.object_type
        && requested.id == stored.id
}

#[cfg_attr(verus_keep_ghost, verus_spec(r => ensures
    r == (exact_fact(requested, stored) && scope@ == stored_scope@),
))]
pub(crate) fn same_live_record(
    requested: EvidenceKey<'_>,
    stored: EvidenceKey<'_>,
    scope: &str,
    stored_scope: &str,
) -> bool {
    same_fact(requested, stored) && scope == stored_scope
}

#[cfg_attr(verus_keep_ghost, verus_spec(r => ensures
    r == (exact_fact(requested, stored) && subject == slot_subject),
))]
pub(crate) fn same_slot(
    requested: EvidenceKey<'_>,
    stored: EvidenceKey<'_>,
    subject: i64,
    slot_subject: i64,
) -> bool {
    same_fact(requested, stored) && subject == slot_subject
}

#[cfg_attr(verus_keep_ghost, verus_spec(result => ensures
    result == (table@ == stored_table@ && column@ == stored_column@
        && (if numeric { stored_type@ == "INTEGER"@ } else { stored_type@ == "TEXT"@ })),
))]
pub(crate) fn same_migrated_column(
    table: &str,
    column: &str,
    numeric: bool,
    stored_table: &str,
    stored_column: &str,
    stored_type: &str,
) -> bool {
    table == stored_table
        && column == stored_column
        && stored_type == if numeric { "INTEGER" } else { "TEXT" }
}

#[cfg_attr(verus_keep_ghost, verus_verify)]
impl Snapshot {
    #[cfg_attr(verus_keep_ghost, verus_spec(r => ensures
        (r is Some) == (exact_fact(requested, fact) && exact_fact(requested, marked)),
        r matches Some(s) ==> s.revision() == requested.version && s.slots_left() == count,
    ))]
    pub(crate) fn bind_snapshot(
        requested: EvidenceKey<'_>,
        fact: EvidenceKey<'_>,
        marked: EvidenceKey<'_>,
        count: usize,
    ) -> Option<Self> {
        if same_fact(requested, fact) && same_fact(requested, marked) {
            Some(Self {
                version: requested.version,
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
