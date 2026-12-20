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

    pub(crate) closed spec fn group_lookup(user: Seq<char>, observed: Seq<char>, kind: Seq<char>, count: usize) -> bool {
        user == observed && kind == "Member"@ && 1 <= count <= 20
    }

    proof fn lookup_cannot_change_identity(a: Seq<char>, b: Seq<char>, observed: Seq<char>, kind: Seq<char>, count: usize)
        requires group_lookup(a, observed, kind, count), group_lookup(b, observed, kind, count),
        ensures a == b,
    {}

    pub(crate) closed spec fn role_allows(role: Seq<char>, action: Seq<char>) -> bool {
        (role == "drive_requester"@ && action == "drive.propose"@)
            || (role == "drive_reviewer"@ && (action == "drive.approve"@ || action == "drive.release"@))
    }
}

#[cfg_attr(verus_keep_ghost, verus_spec(result => ensures
    result == current_window(start, now, expires, age),
))]
pub(crate) const fn current(start: u64, now: u64, expires: u64, age: u64) -> bool {
    start <= now && now < expires && now.saturating_sub(start) < age
}

#[cfg_attr(verus_keep_ghost, verus_spec(result => ensures
    match result {
        Some(bound) => 1 < bound <= 65537 && bound as int - 1 == size as int,
        None => size == 0 || size > 65536,
    },
))]
pub(crate) const fn config_file(size: u64) -> Option<u64> {
    if size > 0 && size <= 65_536 {
        size.checked_add(1)
    } else {
        None
    }
}

#[cfg_attr(verus_keep_ghost, verus_spec(result => ensures
    result == group_lookup(user@, observed@, kind@, count),
))]
pub(crate) fn membership_request(user: &str, observed: &str, kind: &str, count: usize) -> bool {
    count > 0 && count <= 20 && kind == "Member" && observed == user
}

#[cfg_attr(verus_keep_ghost, verus_spec(result => ensures
    match result {
        Some(id) => id@ == action@ && role_allows(role@, id@),
        None => !role_allows(role@, action@),
    },
))]
pub(crate) fn action_granted<'a>(action: &'a str, role: &str) -> Option<&'a str> {
    if (action == "drive.propose" && role == "drive_requester")
        || ((action == "drive.approve" || action == "drive.release") && role == "drive_reviewer")
    {
        Some(action)
    } else {
        None
    }
}
