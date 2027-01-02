#[cfg(verus_keep_ghost)]
use vstd::prelude::*;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(verus_keep_ghost, verus_verify)]
#[allow(
    clippy::struct_excessive_bools,
    reason = "each flag is one independent fact about the same key"
)]
pub(crate) struct Holder {
    pub(crate) key_in_use: bool,
    pub(crate) wrapped: bool,
    pub(crate) same_type: bool,
    pub(crate) other_record: bool,
}

#[cfg(verus_keep_ghost)]
verus! {
    pub(crate) closed spec fn releases_spec(holder: Holder) -> bool {
        holder.key_in_use && holder.wrapped && holder.same_type && !holder.other_record
    }

    proof fn a_key_waiting_for_deletion_releases_nothing(holder: Holder)
        requires !holder.key_in_use,
        ensures !releases_spec(holder),
    {}

    proof fn another_persons_key_releases_nothing(holder: Holder)
        requires holder.other_record || !holder.same_type,
        ensures !releases_spec(holder),
    {}
}

#[cfg_attr(verus_keep_ghost, verus_spec(r => ensures r == releases_spec(holder)))]
pub(crate) const fn releases(holder: Holder) -> bool {
    holder.key_in_use && holder.wrapped && holder.same_type && !holder.other_record
}
