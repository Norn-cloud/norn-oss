#![deny(clippy::default_numeric_fallback)]

#[cfg(verus_keep_ghost)]
use vstd::prelude::*;

#[cfg_attr(not(verus_keep_ghost), derive(Debug, PartialEq, Eq))]
#[derive(Clone, Copy)]
#[cfg_attr(verus_keep_ghost, verus_verify)]
pub struct LiveDocRef {
    pub version: u64,
    pub commit_seq: u64,
    pub segment_idx: usize,
    pub doc_id: u32,
}

#[cfg(verus_keep_ghost)]
verus! {
    pub open spec fn live(doc: LiveDocRef, tombstone: Option<u64>) -> bool {
        match tombstone {
            None => true,
            Some(deleted) => doc.version > deleted,
        }
    }

    pub open spec fn newer(a: LiveDocRef, b: LiveDocRef) -> bool {
        a.version > b.version
            || (a.version == b.version && a.commit_seq > b.commit_seq)
            || (a.version == b.version && a.commit_seq == b.commit_seq
                && a.segment_idx > b.segment_idx)
            || (a.version == b.version && a.commit_seq == b.commit_seq
                && a.segment_idx == b.segment_idx && a.doc_id > b.doc_id)
    }

    pub open spec fn replaces(
        candidate: LiveDocRef, prior: Option<LiveDocRef>, tombstone: Option<u64>,
    ) -> bool {
        live(candidate, tombstone)
            && match prior {
                Some(old) => newer(candidate, old),
                None => true,
            }
    }

    pub open spec fn winner(
        history: Seq<LiveDocRef>, tombstone: Option<u64>,
    ) -> Option<LiveDocRef>
        decreases history.len(),
    {
        if history.len() == 0 {
            None
        } else {
            let old = winner(history.drop_last(), tombstone);
            if replaces(history.last(), old, tombstone) { Some(history.last()) } else { old }
        }
    }

    pub open spec fn maximum_live(
        history: Seq<LiveDocRef>, tombstone: Option<u64>, selected: Option<LiveDocRef>,
    ) -> bool {
        match selected {
            Some(best) => live(best, tombstone) && history.contains(best)
                && forall|i: int| 0 <= i < history.len() && live(#[trigger] history[i], tombstone)
                    ==> !newer(history[i], best),
            None => forall|i: int| 0 <= i < history.len() ==> !live(#[trigger] history[i], tombstone),
        }
    }

    #[verifier::verify]
    pub(crate) proof fn latest_live_is_maximum(
        history: Seq<LiveDocRef>, tombstone: Option<u64>,
    )
        ensures maximum_live(history, tombstone, winner(history, tombstone)),
        decreases history.len(),
    {
        if history.len() == 0 {
            return;
        }
        let prefix = history.drop_last();
        let next = history.last();
        let old = winner(prefix, tombstone);
        latest_live_is_maximum(prefix, tombstone);
        assert(history[history.len() - 1] == next);
        if replaces(next, old, tombstone) {
            assert(history.contains(next));
            assert forall|i: int| 0 <= i < history.len() && live(#[trigger] history[i], tombstone)
                implies !newer(history[i], next) by {
                if i < prefix.len() {
                    assert(prefix[i] == history[i]);
                    if let Some(previous) = old {
                        assert(!newer(prefix[i], previous));
                        assert(newer(next, previous));
                    }
                }
            }
        } else if let Some(previous) = old {
            let j = choose|j: int| 0 <= j < prefix.len() && prefix[j] == previous;
            assert(history[j] == previous);
            assert(history.contains(previous));
            assert forall|i: int| 0 <= i < history.len() && live(#[trigger] history[i], tombstone)
                implies !newer(history[i], previous) by {
                if i < prefix.len() {
                    assert(prefix[i] == history[i]);
                }
            }
        } else {
            assert forall|i: int| 0 <= i < history.len() implies !live(#[trigger] history[i], tombstone) by {
                if i < prefix.len() {
                    assert(prefix[i] == history[i]);
                }
            }
        }
    }

    #[verifier::verify]
    proof fn member_cannot_outrank_winner(
        history: Seq<LiveDocRef>, tombstone: Option<u64>, member: LiveDocRef,
    )
        requires history.contains(member), live(member, tombstone),
        ensures
            winner(history, tombstone).is_some(),
            !newer(member, winner(history, tombstone).unwrap()),
    {
        latest_live_is_maximum(history, tombstone);
        let i = choose|i: int| 0 <= i < history.len() && history[i] == member;
        assert(live(history[i], tombstone));
    }

    #[verifier::verify]
    pub(crate) proof fn scan_order_and_duplicate_entries_are_inert(
        left: Seq<LiveDocRef>, right: Seq<LiveDocRef>, tombstone: Option<u64>,
    )
        requires forall|doc: LiveDocRef| #[trigger] left.contains(doc) == #[trigger] right.contains(doc),
        ensures winner(left, tombstone) == winner(right, tombstone),
    {
        latest_live_is_maximum(left, tombstone);
        latest_live_is_maximum(right, tombstone);
        if let Some(a) = winner(left, tombstone) {
            member_cannot_outrank_winner(right, tombstone, a);
        }
        if let Some(b) = winner(right, tombstone) {
            member_cannot_outrank_winner(left, tombstone, b);
        }
    }

    pub open spec fn keeps_deletion(prior: Option<u64>, next: Option<u64>) -> bool {
        match prior {
            None => true,
            Some(old) => match next {
                Some(new) => new >= old,
                None => false,
            },
        }
    }

    pub open spec fn same_revision(a: LiveDocRef, b: LiveDocRef) -> bool {
        a.version == b.version && a.commit_seq == b.commit_seq
    }

    pub open spec fn compacted_from(
        history: Seq<LiveDocRef>, tombstone: Option<u64>, compacted: Seq<LiveDocRef>,
    ) -> bool {
        match winner(history, tombstone) {
            Some(best) => compacted.len() == 1 && same_revision(compacted[0], best),
            None => compacted.len() == 0,
        }
    }

    pub open spec fn appended_after(late: Seq<LiveDocRef>, before: Seq<LiveDocRef>) -> bool {
        forall|i: int, j: int| #![trigger late[i], before[j]]
            0 <= i < late.len() && 0 <= j < before.len() && same_revision(late[i], before[j])
                ==> newer(late[i], before[j])
    }

    pub open spec fn relocated(late: Seq<LiveDocRef>, moved: Seq<LiveDocRef>) -> bool {
        &&& late.len() == moved.len()
        &&& forall|i: int| 0 <= i < late.len() ==> same_revision(#[trigger] late[i], moved[i])
        &&& forall|i: int, j: int| #![trigger late[i], late[j]]
            0 <= i < late.len() && 0 <= j < late.len()
                ==> newer(late[i], late[j]) == newer(moved[i], moved[j])
    }

    pub open spec fn compaction_replay(
        history: Seq<LiveDocRef>, compacted: Seq<LiveDocRef>, late: Seq<LiveDocRef>,
        moved: Seq<LiveDocRef>, before: Option<u64>,
    ) -> bool {
        &&& compacted_from(history, before, compacted)
        &&& relocated(late, moved)
        &&& appended_after(late, history)
        &&& appended_after(moved, compacted)
    }

    pub open spec fn same_answer(
        history: Seq<LiveDocRef>, compacted: Seq<LiveDocRef>, late: Seq<LiveDocRef>,
        moved: Seq<LiveDocRef>, full: Option<LiveDocRef>, short: Option<LiveDocRef>,
    ) -> bool {
        match (full, short) {
            (None, None) => true,
            (Some(a), Some(b)) => same_revision(a, b)
                && ((history.contains(a) && compacted.contains(b))
                    || exists|i: int| 0 <= i < late.len() && #[trigger] late[i] == a && moved[i] == b),
            _ => false,
        }
    }

    #[verifier::verify]
    pub(crate) proof fn retained_deletions_compose(
        first: Option<u64>, second: Option<u64>, third: Option<u64>,
    )
        requires keeps_deletion(first, second), keeps_deletion(second, third),
        ensures
            keeps_deletion(first, third),
            forall|doc: LiveDocRef| !live(doc, first) ==> !#[trigger] live(doc, third),
    {
    }

    #[verifier::verify]
    proof fn later_deletion_keeps_or_removes_the_winner(
        history: Seq<LiveDocRef>, before: Option<u64>, after: Option<u64>,
    )
        requires keeps_deletion(before, after),
        ensures
            winner(history, after) == match winner(history, before) {
                Some(best) => if live(best, after) { Some(best) } else { None },
                None => None,
            },
    {
        latest_live_is_maximum(history, before);
        latest_live_is_maximum(history, after);
        if let Some(kept) = winner(history, after) {
            assert(live(kept, before));
            member_cannot_outrank_winner(history, before, kept);
            let best = winner(history, before).unwrap();
            assert(live(best, after));
            member_cannot_outrank_winner(history, after, best);
            assert(best == kept);
        } else if let Some(best) = winner(history, before) {
            let i = choose|i: int| 0 <= i < history.len() && history[i] == best;
            assert(!live(history[i], after));
        }
    }

    #[verifier::verify]
    pub(crate) proof fn compaction_then_late_writes_keep_the_answer(
        history: Seq<LiveDocRef>, compacted: Seq<LiveDocRef>, late: Seq<LiveDocRef>,
        moved: Seq<LiveDocRef>, before: Option<u64>, after: Option<u64>,
    )
        requires
            compaction_replay(history, compacted, late, moved, before),
            keeps_deletion(before, after),
        ensures
            same_answer(
                history, compacted, late, moved,
                winner(history + late, after), winner(compacted + moved, after),
            ),
        decreases late.len(),
    {
        if late.len() == 0 {
            assert(history + late =~= history);
            assert(compacted + moved =~= compacted);
            later_deletion_keeps_or_removes_the_winner(history, before, after);
            latest_live_is_maximum(history, before);
            reveal_with_fuel(winner, 3);
            if let Some(best) = winner(history, before) {
                assert(compacted.drop_last().len() == 0);
                assert(compacted.last() == compacted[0]);
                assert(live(compacted[0], after) == live(best, after));
                assert(compacted.contains(compacted[0]));
                assert(history.contains(best));
            }
            return;
        }
        let n = late.len() - 1;
        let late_prefix = late.drop_last();
        let moved_prefix = moved.drop_last();
        assert forall|i: int| 0 <= i < late_prefix.len() implies
            same_revision(#[trigger] late_prefix[i], moved_prefix[i]) by {
            assert(late_prefix[i] == late[i] && moved_prefix[i] == moved[i]);
        }
        assert forall|i: int, j: int| #![trigger late_prefix[i], late_prefix[j]]
            0 <= i < late_prefix.len() && 0 <= j < late_prefix.len() implies
            newer(late_prefix[i], late_prefix[j]) == newer(moved_prefix[i], moved_prefix[j]) by {
            assert(late_prefix[i] == late[i] && late_prefix[j] == late[j]);
            assert(moved_prefix[i] == moved[i] && moved_prefix[j] == moved[j]);
        }
        assert forall|i: int, j: int| #![trigger late_prefix[i], history[j]]
            0 <= i < late_prefix.len() && 0 <= j < history.len()
                && same_revision(late_prefix[i], history[j]) implies
            newer(late_prefix[i], history[j]) by {
            assert(late_prefix[i] == late[i]);
        }
        assert forall|i: int, j: int| #![trigger moved_prefix[i], compacted[j]]
            0 <= i < moved_prefix.len() && 0 <= j < compacted.len()
                && same_revision(moved_prefix[i], compacted[j]) implies
            newer(moved_prefix[i], compacted[j]) by {
            assert(moved_prefix[i] == moved[i]);
        }
        compaction_then_late_writes_keep_the_answer(
            history, compacted, late_prefix, moved_prefix, before, after,
        );
        assert((history + late).drop_last() =~= history + late_prefix);
        assert((compacted + moved).drop_last() =~= compacted + moved_prefix);
        assert((history + late).last() == late[n]);
        assert((compacted + moved).last() == moved[n]);
        assert(same_revision(late[n], moved[n]));
        let full = winner(history + late_prefix, after);
        let short = winner(compacted + moved_prefix, after);
        if let (Some(a), Some(b)) = (full, short) {
            if history.contains(a) && compacted.contains(b) {
                let j = choose|j: int| 0 <= j < history.len() && history[j] == a;
                let k = choose|k: int| 0 <= k < compacted.len() && compacted[k] == b;
                assert(same_revision(late[n], history[j]) ==> newer(late[n], history[j]));
                assert(same_revision(moved[n], compacted[k]) ==> newer(moved[n], compacted[k]));
                assert(newer(late[n], a) == newer(moved[n], b));
            } else {
                let i = choose|i: int| 0 <= i < late_prefix.len()
                    && #[trigger] late_prefix[i] == a && moved_prefix[i] == b;
                assert(late[i] == a && moved[i] == b);
                assert(newer(late[n], late[i]) == newer(moved[n], moved[i]));
            }
        }
        assert(replaces(late[n], full, after) == replaces(moved[n], short, after));
    }

    #[verifier::verify]
    pub(crate) proof fn losing_the_deletion_alone_revives_a_late_write()
        ensures
            exists|history: Seq<LiveDocRef>, compacted: Seq<LiveDocRef>, late: Seq<LiveDocRef>,
                moved: Seq<LiveDocRef>, before: Option<u64>|
                #[trigger] compaction_replay(history, compacted, late, moved, before)
                    && late.len() > 0
                    && !keeps_deletion(before, None)
                    && winner(history + late, before).is_none()
                    && winner(compacted + moved, before).is_none()
                    && winner(compacted + moved, None).is_some(),
    {
        reveal_with_fuel(winner, 4);
        let before = Some(1u64);
        let first = LiveDocRef { version: 1, commit_seq: 1, segment_idx: 0, doc_id: 0 };
        let again = LiveDocRef { version: 1, commit_seq: 1, segment_idx: 1, doc_id: 0 };
        let history = seq![first];
        let compacted = Seq::<LiveDocRef>::empty();
        let late = seq![again];
        let moved = seq![first];
        assert(history.drop_last() =~= Seq::<LiveDocRef>::empty());
        assert((history + late).drop_last() =~= history);
        assert((history + late).last() == again);
        assert(compacted + moved =~= moved);
        assert(moved.drop_last() =~= Seq::<LiveDocRef>::empty());
        assert(winner(history, before).is_none());
        assert(winner(history + late, before).is_none());
        assert(winner(moved, before).is_none());
        assert(winner(moved, None) == Some(first));
        assert(compaction_replay(history, compacted, late, moved, before));
    }
}

#[cfg_attr(verus_keep_ghost, verus_spec(result => ensures
    result == replaces(candidate, prior, tombstone),
))]
#[must_use]
pub const fn selects_live_revision(
    candidate: LiveDocRef,
    prior: Option<LiveDocRef>,
    tombstone: Option<u64>,
) -> bool {
    match tombstone {
        Some(deleted) if candidate.version <= deleted => return false,
        Some(_) | None => {}
    }
    let Some(old) = prior else {
        return true;
    };
    if candidate.version != old.version {
        return candidate.version > old.version;
    }
    if candidate.commit_seq != old.commit_seq {
        return candidate.commit_seq > old.commit_seq;
    }
    if candidate.segment_idx != old.segment_idx {
        return candidate.segment_idx > old.segment_idx;
    }
    candidate.doc_id > old.doc_id
}

#[cfg_attr(verus_keep_ghost, verus_spec(result => ensures
    result == keeps_deletion(Some(prior), next),
))]
#[must_use]
pub(crate) const fn retains_deletion(prior: u64, next: Option<u64>) -> bool {
    match next {
        Some(kept) => kept >= prior,
        None => false,
    }
}

#[cfg_attr(verus_keep_ghost, verus_spec(result => ensures
    keeps_deletion(prior, Some(result)),
    result >= deleted,
    result == deleted || prior == Some(result),
))]
#[must_use]
pub(crate) const fn advance_deletion(prior: Option<u64>, deleted: u64) -> u64 {
    match prior {
        Some(kept) if kept > deleted => kept,
        Some(_) | None => deleted,
    }
}
