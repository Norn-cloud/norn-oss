#[cfg(verus_keep_ghost)]
use vstd::prelude::*;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(verus_keep_ghost, verus_verify)]
#[allow(
    clippy::struct_excessive_bools,
    reason = "each flag is one independent fact about the same write"
)]
pub(crate) struct Change {
    pub(crate) changed: bool,
    pub(crate) empty: bool,
    pub(crate) direct: bool,
    pub(crate) sealed_for_this_person: bool,
    pub(crate) key_in_use: bool,
}

#[cfg(verus_keep_ghost)]
verus! {
    proof fn new_text_is_saved_only_sealed_directly_and_under_a_key_in_use(by: Change)
        requires admits_spec(by), by.changed, !by.empty,
        ensures by.direct, by.sealed_for_this_person, by.key_in_use,
    {}

    proof fn a_record_stays_editable_after_erasure(by: Change)
        requires !by.changed,
        ensures admits_spec(by),
    {}

    pub(crate) closed spec fn admits_spec(by: Change) -> bool {
        by.changed ==> by.empty || (by.direct && by.sealed_for_this_person && by.key_in_use)
    }
}

#[cfg_attr(verus_keep_ghost, verus_spec(r => ensures r == admits_spec(by)))]
pub(crate) const fn admits(by: Change) -> bool {
    !by.changed || by.empty || by.direct && by.sealed_for_this_person && by.key_in_use
}
