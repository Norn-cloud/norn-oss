#![cfg_attr(verus_keep_ghost, feature(proc_macro_hygiene))]

#[cfg(verus_keep_ghost)]
use vstd::prelude::*;

#[cfg(verus_keep_ghost)]
verus! {
    pub(crate) closed spec fn outside(seen: Option<(i64, u64)>, now: i64, changes: u64) -> bool {
        seen matches Some((version, at)) && version != now && at == changes
    }

    proof fn a_change_without_an_own_save_is_noticed(version: i64, now: i64, changes: u64)
        requires version != now,
        ensures outside(Some((version, changes)), now, changes),
    {}

    proof fn an_unchanged_file_keeps_its_opening(seen: Option<(i64, u64)>, now: i64, changes: u64)
        requires seen matches Some((version, _)) ==> version == now,
        ensures !outside(seen, now, changes),
    {}
}

#[cfg_attr(verus_keep_ghost, verus_spec(r => ensures
    (r is Some) == (0 <= drawn <= 9_007_199_254_740_991),
    r matches Some(number) ==> number as int == drawn as int,
))]
pub(crate) fn opening_number(drawn: i64) -> Option<u64> {
    if drawn <= 9_007_199_254_740_991 {
        u64::try_from(drawn).ok()
    } else {
        None
    }
}

#[cfg_attr(verus_keep_ghost, verus_spec(r => ensures
    r == outside(seen, now, changes),
))]
pub(crate) const fn changed_outside(seen: Option<(i64, u64)>, now: i64, changes: u64) -> bool {
    match seen {
        Some((version, at)) => version != now && at == changes,
        None => false,
    }
}

#[cfg_attr(verus_keep_ghost, verus_spec(r => ensures
    r == (rebuilt || before != after),
))]
pub(crate) const fn changed_rows(rebuilt: bool, before: u64, after: u64) -> bool {
    rebuilt || before != after
}

#[cfg_attr(verus_keep_ghost, verus_spec(r => ensures
    r == (read_only && !in_transaction),
))]
pub(crate) const fn may_read(read_only: bool, in_transaction: bool) -> bool {
    read_only && !in_transaction
}

#[cfg_attr(verus_keep_ghost, verus_spec(r => ensures
    (r is Some) == (before == after),
    r matches Some(changes) ==> changes == before && changes == after,
))]
pub(crate) const fn settled_changes(before: u64, after: u64) -> Option<u64> {
    if before == after { Some(after) } else { None }
}

#[cfg_attr(verus_keep_ghost, verus_spec(r => ensures
    r == (began && in_transaction),
))]
pub(crate) const fn ends_snapshot(began: bool, in_transaction: bool) -> bool {
    began && in_transaction
}
