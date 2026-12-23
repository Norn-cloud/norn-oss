#[cfg(verus_keep_ghost)]
use vstd::prelude::*;

#[cfg(verus_keep_ghost)]
verus! {
    pub(crate) closed spec fn covers_own_commit(head: u64, commits: bool, seen: u64) -> bool {
        head < u64::MAX ==> seen as int == head as int + (if commits { 1int } else { 0int })
    }

    proof fn only_a_later_commit_releases(head: u64, commits: bool, seen: u64, later: u64)
        requires head < u64::MAX, covers_own_commit(head, commits, seen),
        ensures
            seen < later <==> later as int > head as int + (if commits { 1int } else { 0int }),
    {}
}

#[cfg_attr(verus_keep_ghost, verus_spec(r => ensures
    covers_own_commit(head, commits, r),
))]
pub(crate) const fn seen_commit(head: u64, commits: bool) -> u64 {
    if commits {
        head.saturating_add(1)
    } else {
        head
    }
}

#[cfg_attr(verus_keep_ghost, verus_spec(r => ensures
    r >= wanted,
    match last {
        None => r == wanted,
        Some(at) => {
            &&& at as int + gap as int <= u64::MAX as int ==> r as int >= at as int + gap as int
            &&& r == wanted || r as int <= at as int + gap as int
        },
    },
))]
pub(crate) const fn spaced(wanted: u64, last: Option<u64>, gap: u64) -> u64 {
    match last {
        None => wanted,
        Some(at) => {
            let free = match at.checked_add(gap) {
                Some(next) => next,
                None => at,
            };
            if free > wanted { free } else { wanted }
        }
    }
}

#[cfg_attr(verus_keep_ghost, verus_spec(r => ensures
    r <= 9_007_199_254_740_991,
    r <= now,
    now <= 9_007_199_254_740_991 ==> r == now,
))]
pub(crate) const fn stored_time(now: u64) -> u64 {
    if now < 9_007_199_254_740_991 {
        now
    } else {
        9_007_199_254_740_991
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
    r == (adds ==> action && !quantity),
))]
pub(crate) const fn may_track(adds: bool, action: bool, quantity: bool) -> bool {
    !adds || (action && !quantity)
}

#[cfg_attr(verus_keep_ghost, verus_spec(r => ensures
    r == (found.is_some() && found != Some(0i64)),
))]
pub(crate) const fn must_match(found: Option<i64>) -> bool {
    match found {
        Some(0) | None => false,
        Some(_) => true,
    }
}
