#[cfg(verus_keep_ghost)]
use vstd::prelude::*;

#[cfg(verus_keep_ghost)]
verus! {
    pub(crate) closed spec fn projection_bound(limit: u32, rows: usize) -> bool {
        limit == 1 && rows <= 1
    }

    proof fn projection_within_limit(limit: u32, rows: usize)
        requires projection_bound(limit, rows),
        ensures rows as int <= limit as int,
    {}
}

#[cfg_attr(verus_keep_ghost, verus_spec(result => ensures
    result == (loopback && bound),
))]
pub(crate) const fn local_listener(loopback: bool, bound: bool) -> bool {
    loopback && bound
}

#[cfg_attr(verus_keep_ghost, verus_spec(result => ensures
    result == (received@ == expected@ && size <= 4096 && !overrides),
))]
pub(crate) fn scoped_request(received: &str, expected: &str, size: usize, overrides: bool) -> bool {
    received == expected && size <= 4096 && !overrides
}

#[cfg_attr(verus_keep_ghost, verus_spec(result => ensures
    result == (view@ == "drive.pending"@ && projection_bound(limit, rows)),
))]
pub(crate) fn pending_projection(view: &str, limit: u32, rows: usize) -> bool {
    view == "drive.pending" && limit == 1 && rows <= 1
}
