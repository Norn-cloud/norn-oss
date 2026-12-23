#[cfg(verus_keep_ghost)]
use vstd::prelude::*;

#[cfg(verus_keep_ghost)]
verus! {
    pub(crate) closed spec fn wake_marker(next: Option<u64>, r: u64) -> bool {
        &&& r <= 9_007_199_254_740_992
        &&& next == None <==> r == 9_007_199_254_740_992
        &&& match next {
            Some(at) => at < 9_007_199_254_740_992 ==> r == at,
            None => true,
        }
    }

    proof fn stopped_is_never_read_as_a_time(a: Option<u64>, b: Option<u64>, r: u64)
        requires wake_marker(a, r), wake_marker(b, r),
        ensures a == None <==> b == None,
    {}
}

#[cfg_attr(verus_keep_ghost, verus_spec(r => ensures
    wake_marker(next, r),
))]
pub(crate) const fn stored_wake(next: Option<u64>) -> u64 {
    match next {
        Some(at) => {
            if at < 9_007_199_254_740_992 {
                at
            } else {
                9_007_199_254_740_991
            }
        }
        None => 9_007_199_254_740_992,
    }
}

#[cfg_attr(verus_keep_ghost, verus_spec(r => ensures
    r == (stored == Some(incarnation)),
))]
pub(crate) const fn same_firing(stored: Option<u64>, incarnation: u64) -> bool {
    match stored {
        Some(seen) => seen == incarnation,
        None => false,
    }
}

#[cfg_attr(verus_keep_ghost, verus_spec(r => ensures
    r == (pending || removes),
))]
pub(crate) const fn may_change(pending: bool, removes: bool) -> bool {
    pending || removes
}
