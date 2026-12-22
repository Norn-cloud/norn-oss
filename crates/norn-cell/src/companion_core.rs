#![cfg_attr(verus_keep_ghost, feature(proc_macro_hygiene))]

#[cfg(verus_keep_ghost)]
use vstd::prelude::*;

#[cfg(verus_keep_ghost)]
verus! {
    pub(crate) closed spec fn step(size: nat) -> bool
        decreases size,
    {
        size == 65_536 || (size > 65_536 && size % 2 == 0 && step(size / 2))
    }

    pub(crate) closed spec fn part_within(from: u64, to: u64, through: u64) -> Option<u64> {
        let end = if to <= through { to } else { through };
        if 1 <= from && from <= end { Some(end) } else { None }
    }
}

#[cfg_attr(verus_keep_ghost, verus_spec(result => ensures
    result matches Some(padding) ==> used + padding <= usize::MAX
        && step((used + padding) as nat)
        && (used + padding == 65_536 || (used + padding) / 2 < used),
))]
pub(crate) fn padding(used: usize) -> Option<usize> {
    let mut size: usize = 65_536;
    #[cfg_attr(verus_keep_ghost, verus_spec(
        invariant
            size >= 65_536,
            step(size as nat),
            size == 65_536 || size / 2 < used,
        decreases usize::MAX - size,
    ))]
    while size < used {
        #[cfg(verus_keep_ghost)]
        proof! {
            assert(step((size * 2) as nat)) by {
                assert((size * 2) / 2 == size as int);
                assert((size * 2) % 2 == 0);
            }
        }
        let Some(next) = size.checked_mul(2) else {
            return None;
        };
        size = next;
    }
    size.checked_sub(used)
}

#[cfg_attr(verus_keep_ghost, verus_spec(result => ensures
    result == part_within(from, to, through),
    result matches Some(end) ==> from <= end && end <= to && end <= through,
))]
pub(crate) const fn within(from: u64, to: u64, through: u64) -> Option<u64> {
    let end = if to <= through { to } else { through };
    if 1 <= from && from <= end {
        Some(end)
    } else {
        None
    }
}
