#![deny(clippy::default_numeric_fallback)]
#![cfg_attr(verus_keep_ghost, feature(proc_macro_hygiene))]

#[cfg(verus_keep_ghost)]
use vstd::prelude::*;

#[cfg(verus_keep_ghost)]
verus! {
    closed spec fn overlaps(a: u64, b: u64) -> bool {
        (a & b) != 0
    }

    closed spec fn granted_row(grants: u64, closure: Seq<u64>, parent: int) -> u64 {
        if 0 <= parent < 64 && parent < closure.len()
            && grants & (1u64 << (parent as usize)) != 0 {
            closure[parent]
        } else {
            0
        }
    }

    closed spec fn supported_by(
        grants: u64, closure: Seq<u64>, limit: int, probe: u64,
    ) -> bool {
        exists |i: int| 0 <= i < limit
            && #[trigger] overlaps(granted_row(grants, closure, i), probe)
    }

    closed spec fn represents(
        covered: u64, grants: u64, closure: Seq<u64>, limit: int,
    ) -> bool {
        forall |probe: u64| #[trigger] overlaps(covered, probe) ==
            supported_by(grants, closure, limit, probe)
    }

    pub(crate) closed spec fn every_required_bit_covered(
        required: u64, grants: u64, closure: Seq<u64>,
    ) -> bool {
        forall |probe: u64| #[trigger] overlaps(required, probe) ==>
            supported_by(grants, closure, 64, probe)
    }

    #[verifier::verify]
    proof fn cover_next_row(
        covered: u64, added: u64, grants: u64, closure: Seq<u64>, index: int,
    )
        requires
            0 <= index < 64,
            represents(covered, grants, closure, index),
            added == granted_row(grants, closure, index),
        ensures represents(covered | added, grants, closure, index + 1),
    {
        assert forall |probe: u64| #[trigger] overlaps(covered | added, probe) ==
            supported_by(grants, closure, index + 1, probe) by {
            assert((((covered | added) & probe) != 0u64)
                == (((covered & probe) != 0u64) || ((added & probe) != 0u64))) by (bit_vector);
            assert(overlaps(covered, probe) == supported_by(grants, closure, index, probe));
            if supported_by(grants, closure, index + 1, probe) {
                let i = choose |i: int| 0 <= i < index + 1
                    && overlaps(granted_row(grants, closure, i), probe);
                if i < index {
                    assert(supported_by(grants, closure, index, probe));
                } else {
                    assert(i == index);
                    assert(overlaps(added, probe));
                }
            } else if overlaps(covered, probe) {
                let i = choose |i: int| 0 <= i < index
                    && overlaps(granted_row(grants, closure, i), probe);
                assert(i < index + 1);
                assert(supported_by(grants, closure, index + 1, probe));
            } else if overlaps(added, probe) {
                assert(overlaps(granted_row(grants, closure, index), probe));
                assert(supported_by(grants, closure, index + 1, probe));
            }
        }
    }

    #[verifier::verify]
    proof fn cover_mask_is_exact(
        required: u64, covered: u64, grants: u64, closure: Seq<u64>,
    )
        requires represents(covered, grants, closure, 64),
        ensures (required & !covered == 0) <==> every_required_bit_covered(required, grants, closure),
    {
        if required & !covered == 0 {
            assert forall |probe: u64| #[trigger] overlaps(required, probe)
                implies supported_by(grants, closure, 64, probe) by {
                assert(((required & !covered) == 0u64 && (required & probe) != 0u64)
                    ==> (covered & probe) != 0u64) by (bit_vector);
                assert(overlaps(covered, probe));
            }
        } else {
            let missing = required & !covered;
            assert((required & (required & !covered)) == (required & !covered)
                && (covered & (required & !covered)) == 0u64) by (bit_vector);
            assert(overlaps(required, missing));
            assert(!overlaps(covered, missing));
            assert(!supported_by(grants, closure, 64, missing));
        }
    }
}

#[cfg_attr(verus_keep_ghost, verus_spec(result => ensures
    result == every_required_bit_covered(required, grants, closure@),
))]
pub(crate) fn covers_bits(required: u64, grants: u64, closure: &[u64]) -> bool {
    let mut covered = 0_u64;
    let mut index = 0_usize;
    #[cfg(verus_keep_ghost)]
    proof! {
        assert forall |probe: u64| !overlaps(0u64, probe) by {
            assert((0u64 & probe) == 0u64) by (bit_vector);
        }
        assert(represents(covered, grants, closure@, 0));
    }
    #[cfg_attr(verus_keep_ghost, verus_spec(
        invariant
            index <= 64,
            represents(covered, grants, closure@, index as int),
        decreases 64 - index,
    ))]
    while index < 64 {
        let added = if grants & (1_u64 << index) != 0 {
            match closure.get(index) {
                Some(mask) => *mask,
                None => 0,
            }
        } else {
            0
        };
        #[cfg(verus_keep_ghost)]
        proof! {
            cover_next_row(covered, added, grants, closure@, index as int);
        }
        covered |= added;
        index = index.saturating_add(1);
    }
    #[cfg(verus_keep_ghost)]
    proof! {
        cover_mask_is_exact(required, covered, grants, closure@);
    }
    required & !covered == 0
}
