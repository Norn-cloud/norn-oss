#![deny(clippy::default_numeric_fallback)]
#![cfg_attr(verus_keep_ghost, feature(proc_macro_hygiene))]

#[cfg(verus_keep_ghost)]
use vstd::prelude::*;

#[cfg(verus_keep_ghost)]
verus! {
    closed spec fn contains(word: u64, position: u32) -> bool {
        position < 64 && ((word >> position) & 1u64) == 1u64
    }

    closed spec fn same_members(actual: u64, expected: u64) -> bool {
        forall |p: u32| #[trigger] contains(actual, p) == contains(expected, p)
    }

    closed spec fn member(low: u64, high: Seq<u64>, p: nat) -> bool {
        if p < 64 {
            contains(low, p as u32)
        } else {
            let word = (p as int) / 64 - 1;
            0 <= word < high.len() && contains(high[word], (p % 64) as u32)
        }
    }

    closed spec fn represents(low: u64, high: Seq<u64>, expected: u64) -> bool {
        forall |p: nat| #[trigger] member(low, high, p)
            == (p < 64 && contains(expected, p as u32))
    }

    closed spec fn records(before: u64, position: u32, after: u64) -> bool {
        forall |p: u32| #[trigger] contains(after, p) ==
            (contains(before, p) || (p < 64 && p == position))
    }

    closed spec fn complete(
        reads: u64, exists: u64, high_reads: Seq<u64>, high_exists: Seq<u64>,
        all_reads: u64, all_exists: u64,
    ) -> bool {
        same_members(reads, all_reads) && same_members(exists, all_exists)
            && high_reads.len() == 0 && high_exists.len() == 0
    }

    #[verifier::verify]
    proof fn equal_above(left: u64, right: u64, offset: u32)
        requires offset < 64, same_members(left, right),
        ensures (left >> offset) == (right >> offset),
        decreases 64 - offset as int,
    {
        assert(contains(left, offset) == contains(right, offset));
        assert((((left >> offset) & 1u64) == 1u64) == (((right >> offset) & 1u64) == 1u64));
        assert(((((left >> offset) & 1u64) == 1u64) == (((right >> offset) & 1u64) == 1u64))
            ==> ((left >> offset) & 1u64) == ((right >> offset) & 1u64)) by (bit_vector);
        if offset < 63 {
            equal_above(left, right, (offset + 1u32) as u32);
            assert((offset < 63u32
                && ((left >> offset) & 1u64) == ((right >> offset) & 1u64)
                && (left >> ((offset + 1u32) as u32)) == (right >> ((offset + 1u32) as u32)))
                ==> (left >> offset) == (right >> offset)) by (bit_vector);
        } else {
            assert((offset == 63u32
                && ((left >> offset) & 1u64) == ((right >> offset) & 1u64))
                ==> (left >> offset) == (right >> offset)) by (bit_vector);
        }
    }

    #[verifier::verify]
    proof fn no_spill(low: u64, high: Seq<u64>, expected: u64)
        requires high.len() == 0, same_members(low, expected),
        ensures represents(low, high, expected),
    {
        assert forall |p: nat| #[trigger] member(low, high, p)
            == (p < 64 && contains(expected, p as u32)) by {
            if p < 64 {
                assert(contains(low, p as u32) == contains(expected, p as u32));
            }
        }
    }

    #[verifier::verify]
    proof fn extensional(left: u64, right: u64)
        ensures (left == right) == same_members(left, right),
    {
        if same_members(left, right) {
            equal_above(left, right, 0u32);
            assert(left >> 0u32 == left && right >> 0u32 == right) by (bit_vector);
        }
    }
}

#[inline]
#[cfg_attr(verus_keep_ghost, verus_spec(result => ensures
    records(word, position, result),
    position >= 64 ==> result == word,
))]
pub(crate) fn observe(word: u64, position: u32) -> u64 {
    if position >= 64 {
        return word;
    }
    #[cfg(verus_keep_ghost)]
    proof! {
        let updated = word | (1u64 << position);
        assert forall |p: u32| #[trigger] contains(updated, p) ==
            (contains(word, p) || (p < 64 && p == position)) by {
            assert((position < 64u32 && p < 64u32)
                ==> (((((word | (1u64 << position)) >> p) & 1u64) == 1u64)
                    == ((((word >> p) & 1u64) == 1u64) || p == position))) by (bit_vector);
        }
    }
    word | (1_u64 << position)
}

#[inline]
#[cfg_attr(verus_keep_ghost, verus_spec(result => ensures
    result == complete(reads, exists, high_reads@, high_exists@, all_reads, all_exists),
    result ==> represents(reads, high_reads@, all_reads),
    result ==> represents(exists, high_exists@, all_exists),
))]
pub(crate) fn can_share(
    reads: u64,
    exists: u64,
    high_reads: &[u64],
    high_exists: &[u64],
    all_reads: u64,
    all_exists: u64,
) -> bool {
    #[cfg(verus_keep_ghost)]
    proof! {
        extensional(reads, all_reads);
        extensional(exists, all_exists);
        if complete(reads, exists, high_reads@, high_exists@, all_reads, all_exists) {
            no_spill(reads, high_reads@, all_reads);
            no_spill(exists, high_exists@, all_exists);
        }
    }
    reads == all_reads && exists == all_exists && high_reads.is_empty() && high_exists.is_empty()
}
