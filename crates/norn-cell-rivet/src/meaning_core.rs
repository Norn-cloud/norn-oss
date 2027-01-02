#[cfg(verus_keep_ghost)]
use vstd::prelude::*;

#[cfg(verus_keep_ghost)]
verus! {
    pub(crate) closed spec fn leaves(named: bool, encrypted: bool, same_machine: bool) -> bool {
        named && (encrypted || same_machine)
    }

    proof fn text_stays_unless_its_workspace_is_named(encrypted: bool, same_machine: bool)
        ensures !leaves(false, encrypted, same_machine),
    {}

    proof fn text_never_crosses_an_open_network(named: bool)
        ensures !leaves(named, false, false),
    {}
}

#[cfg_attr(verus_keep_ghost, verus_spec(result => ensures
    result == leaves(named, encrypted, same_machine),
))]
pub(crate) const fn may_leave(named: bool, encrypted: bool, same_machine: bool) -> bool {
    named && (encrypted || same_machine)
}
