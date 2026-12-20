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
