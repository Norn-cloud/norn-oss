#![deny(clippy::default_numeric_fallback)]

#[cfg(verus_keep_ghost)]
use vstd::prelude::*;

#[derive(Clone, Copy, Debug)]
#[cfg_attr(verus_keep_ghost, verus_verify)]
pub(crate) struct Commitment {
    pub(crate) words: (u64, u64, u64, u64),
}

#[derive(Clone, Copy)]
#[cfg_attr(verus_keep_ghost, verus_verify)]
pub(crate) struct WrittenRow<'a> {
    pub(crate) world: &'a str,
    pub(crate) object_type: &'a str,
    pub(crate) id: &'a str,
    pub(crate) version: u64,
    pub(crate) commitment: Commitment,
}

#[derive(Debug)]
#[cfg_attr(verus_keep_ghost, verus_verify)]
pub(crate) struct Vouched {
    commitment: Commitment,
}

#[cfg(verus_keep_ghost)]
verus! {
    impl Vouched {
        pub(crate) closed spec fn vouches_for(&self) -> Commitment { self.commitment }
    }

    pub(crate) closed spec fn same_row(stored: WrittenRow, receipted: WrittenRow) -> bool {
        stored.world@ == receipted.world@ && stored.object_type@ == receipted.object_type@
            && stored.id@ == receipted.id@ && stored.version == receipted.version
            && stored.commitment == receipted.commitment
    }

    pub(crate) closed spec fn admitted(vouched: Commitment, stored: Commitment, live: Commitment) -> bool {
        vouched == stored && live == stored
    }

    pub(crate) closed spec fn proven_from_history(
        receipted: Set<Commitment>, stored: Commitment, live: Commitment,
    ) -> bool {
        receipted.contains(stored) && live == stored
    }

    pub(crate) closed spec fn collision_free<R>(commit: spec_fn(R) -> Commitment) -> bool {
        forall |left: R, right: R| #[trigger] commit(left) == #[trigger] commit(right) ==> left == right
    }

    pub(crate) closed spec fn receipts_only_added(earlier: Set<Commitment>, later: Set<Commitment>) -> bool {
        earlier.subset_of(later)
    }

    #[verifier::verify]
    pub(crate) proof fn remembered_answer_is_the_history_answer(
        receipted: Set<Commitment>, later: Set<Commitment>, vouched: Commitment, stored: Commitment, live: Commitment,
    )
        requires receipted.contains(vouched), receipts_only_added(receipted, later),
        ensures
            admitted(vouched, stored, live) ==> proven_from_history(later, stored, live),
            vouched == stored ==> (admitted(vouched, stored, live) <==> proven_from_history(later, stored, live)),
    {}

    #[verifier::verify]
    pub(crate) proof fn changed_record_is_never_admitted<R>(
        commit: spec_fn(R) -> Commitment, receipted: R, live: R, stored: Commitment,
    )
        requires collision_free(commit), live != receipted,
        ensures !admitted(commit(receipted), stored, commit(live)),
    {
        if admitted(commit(receipted), stored, commit(live)) {
            assert(commit(receipted) == commit(live));
        }
    }
}

#[cfg_attr(verus_keep_ghost, verus_spec(r => ensures
    r == (left == right),
))]
const fn same_commitment(left: Commitment, right: Commitment) -> bool {
    left.words.0 == right.words.0
        && left.words.1 == right.words.1
        && left.words.2 == right.words.2
        && left.words.3 == right.words.3
}

#[cfg_attr(verus_keep_ghost, verus_verify)]
impl Vouched {
    #[cfg_attr(verus_keep_ghost, verus_spec(r => ensures
        (r is Some) == same_row(stored, receipted),
        r matches Some(vouched) ==> vouched.vouches_for() == receipted.commitment,
    ))]
    pub(crate) fn by_receipt(stored: WrittenRow<'_>, receipted: WrittenRow<'_>) -> Option<Self> {
        if stored.world == receipted.world
            && stored.object_type == receipted.object_type
            && stored.id == receipted.id
            && stored.version == receipted.version
            && same_commitment(stored.commitment, receipted.commitment)
        {
            Some(Self {
                commitment: receipted.commitment,
            })
        } else {
            None
        }
    }

    #[cfg_attr(verus_keep_ghost, verus_spec(r => ensures
        r == admitted(self.vouches_for(), stored, live),
    ))]
    pub(crate) const fn admits(&self, stored: Commitment, live: Commitment) -> bool {
        same_commitment(self.commitment, stored) && same_commitment(live, stored)
    }
}
