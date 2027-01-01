#[cfg(verus_keep_ghost)]
use vstd::prelude::*;

#[cfg(verus_keep_ghost)]
verus! {
    pub(crate) open spec fn marked(word: u64, bit: u64) -> bool {
        (word >> bit) & 1u64 == 1u64
    }
}

#[cfg_attr(verus_keep_ghost, verus_spec(result => ensures
    result == (bit < 64 && marked(word, bit)),
))]
pub(crate) const fn has_bit(word: u64, bit: u64) -> bool {
    if bit >= 64 {
        return false;
    }
    #[cfg(verus_keep_ghost)]
    proof! {
        assert(bit < 64u64 ==> (((word & (1u64 << bit)) != 0u64) == (((word >> bit) & 1u64) == 1u64)))
            by (bit_vector);
    }
    word & (1_u64 << bit) != 0
}

#[cfg_attr(verus_keep_ghost, verus_spec(result => ensures
    forall |other: u64| other < 64 ==> #[trigger] marked(result, other) == (marked(word, other) || other == bit),
))]
pub(crate) const fn with_bit(word: u64, bit: u64) -> u64 {
    if bit >= 64 {
        return word;
    }
    #[cfg(verus_keep_ghost)]
    proof! {
        assert forall |other: u64| other < 64 implies
            #[trigger] marked(word | (1u64 << bit), other) == (marked(word, other) || other == bit) by {
            assert(bit < 64u64 && other < 64u64 ==> ((((word | (1u64 << bit)) >> other) & 1u64 == 1u64)
                == (((word >> other) & 1u64 == 1u64) || other == bit))) by (bit_vector);
        }
    }
    word | (1_u64 << bit)
}

#[cfg_attr(verus_keep_ghost, verus_spec(result => ensures
    forall |bit: u64| bit < 64 ==> #[trigger] marked(result, bit) == (marked(left, bit) && marked(right, bit)),
))]
pub(crate) const fn in_both(left: u64, right: u64) -> u64 {
    #[cfg(verus_keep_ghost)]
    proof! {
        assert forall |bit: u64| bit < 64 implies
            #[trigger] marked(left & right, bit) == (marked(left, bit) && marked(right, bit)) by {
            assert(bit < 64u64 ==> ((((left & right) >> bit) & 1u64 == 1u64)
                == (((left >> bit) & 1u64 == 1u64) && ((right >> bit) & 1u64 == 1u64)))) by (bit_vector);
        }
    }
    left & right
}

#[cfg_attr(verus_keep_ghost, verus_spec(result => ensures
    forall |bit: u64| bit < 64 ==> #[trigger] marked(result, bit) == (marked(left, bit) || marked(right, bit)),
))]
pub(crate) const fn in_either(left: u64, right: u64) -> u64 {
    #[cfg(verus_keep_ghost)]
    proof! {
        assert forall |bit: u64| bit < 64 implies
            #[trigger] marked(left | right, bit) == (marked(left, bit) || marked(right, bit)) by {
            assert(bit < 64u64 ==> ((((left | right) >> bit) & 1u64 == 1u64)
                == (((left >> bit) & 1u64 == 1u64) || ((right >> bit) & 1u64 == 1u64)))) by (bit_vector);
        }
    }
    left | right
}
