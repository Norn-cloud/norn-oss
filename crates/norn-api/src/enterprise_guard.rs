#[cfg(verus_keep_ghost)]
use vstd::prelude::*;

#[cfg(verus_keep_ghost)]
verus! {
    pub(crate) closed spec fn current_window(start: u64, now: u64, expires: u64, age: u64) -> bool {
        start <= now && now < expires && (now as int) - (start as int) < age as int
    }

    proof fn expired_window_stays_closed(start: u64, now: u64, later: u64, expires: u64, age: u64)
        requires start <= now, now <= later, !current_window(start, now, expires, age),
        ensures !current_window(start, later, expires, age),
    {}
}

#[cfg_attr(verus_keep_ghost, verus_spec(result => ensures
    result == current_window(start, now, expires, age),
))]
pub(crate) const fn current(start: u64, now: u64, expires: u64, age: u64) -> bool {
    start <= now && now < expires && now.saturating_sub(start) < age
}

#[cfg_attr(verus_keep_ghost, verus_spec(result => ensures
    result == (regular && distinct && 0 < size && size <= 65536),
))]
pub(crate) const fn config_file(regular: bool, distinct: bool, size: u64) -> bool {
    regular && distinct && size > 0 && size <= 65_536
}

#[cfg_attr(verus_keep_ghost, verus_spec(result => ensures
    result == (delegated && 0 < count && count <= 20),
))]
pub(crate) const fn membership_request(delegated: bool, count: usize) -> bool {
    delegated && count > 0 && count <= 20
}

#[cfg_attr(verus_keep_ghost, verus_spec(result => ensures
    result == (!preview && ((action@ == "drive.propose"@ && requester)
        || ((action@ == "drive.approve"@ || action@ == "drive.release"@) && reviewer))),
))]
pub(crate) fn action_granted(action: &str, preview: bool, requester: bool, reviewer: bool) -> bool {
    !preview
        && ((action == "drive.propose" && requester)
            || ((action == "drive.approve" || action == "drive.release") && reviewer))
}
