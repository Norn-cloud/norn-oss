#[cfg(verus_keep_ghost)]
use vstd::prelude::*;

#[cfg(verus_keep_ghost)]
verus! {
    pub(crate) closed spec fn every_version(base: u64, last: u64, window: u64, seen: u64) -> bool {
        1 <= base && base <= last && last - base <= window && seen as int == last - base + 1
    }

    proof fn no_version_is_left_out(base: u64, last: u64, window: u64, seen: u64, version: u64)
        requires every_version(base, last, window, seen), base <= version, version <= last,
        ensures version - base < seen,
    {}

    pub(crate) closed spec fn same_ground(last: u64, earlier: Option<u64>, pinned: bool) -> bool {
        match earlier {
            Some(version) => !pinned && version as int == last as int + 1,
            None => pinned,
        }
    }

    proof fn a_repeat_uses_the_first_ground(a: u64, b: u64, earlier: u64, x: bool, y: bool)
        requires same_ground(a, Some(earlier), x), same_ground(b, Some(earlier), y),
        ensures a == b,
    {}
}

#[cfg_attr(verus_keep_ghost, verus_spec(result => ensures
    result == every_version(base, last, window, seen),
))]
pub(crate) const fn covered(base: u64, last: u64, window: u64, seen: u64) -> bool {
    match last.checked_sub(base) {
        Some(behind) => match seen.checked_sub(1_u64) {
            Some(later) => base > 0 && behind <= window && later == behind,
            None => false,
        },
        None => false,
    }
}

#[cfg_attr(verus_keep_ghost, verus_spec(result => ensures
    result == same_ground(last, earlier, pinned),
))]
pub(crate) const fn grounded(last: u64, earlier: Option<u64>, pinned: bool) -> bool {
    match earlier {
        Some(version) => match version.checked_sub(1_u64) {
            Some(before) => !pinned && before == last,
            None => false,
        },
        None => pinned,
    }
}
