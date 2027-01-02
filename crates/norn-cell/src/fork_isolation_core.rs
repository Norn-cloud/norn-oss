#[cfg(verus_keep_ghost)]
use vstd::prelude::*;

#[cfg(verus_keep_ghost)]
verus! {
    pub(crate) closed spec fn main_world_access_permitted(is_fork: bool) -> bool {
        !is_fork
    }

    pub(crate) closed spec fn fork_cleanup_permitted(is_fork: bool) -> bool {
        is_fork
    }

    proof fn fork_never_accesses_main_only_state(is_fork: bool)
        requires is_fork,
        ensures !main_world_access_permitted(is_fork),
    {}

    proof fn main_never_runs_fork_cleanup(is_fork: bool)
        requires !is_fork,
        ensures !fork_cleanup_permitted(is_fork),
    {}
}

#[cfg_attr(verus_keep_ghost, verus_spec(result => ensures
    result == main_world_access_permitted(is_fork),
))]
pub(crate) const fn main_world_only(is_fork: bool) -> bool {
    !is_fork
}

#[cfg_attr(verus_keep_ghost, verus_spec(result => ensures
    result == fork_cleanup_permitted(is_fork),
))]
pub(crate) const fn fork_world_only(is_fork: bool) -> bool {
    is_fork
}
