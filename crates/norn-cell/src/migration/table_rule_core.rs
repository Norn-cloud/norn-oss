#![deny(clippy::default_numeric_fallback)]

#[cfg(verus_keep_ghost)]
use vstd::prelude::*;

#[derive(Clone, Copy)]
#[cfg_attr(verus_keep_ghost, verus_verify)]
pub(crate) enum Change {
    Add,
    RemoveIndex,
    RemoveTable { derived: bool, filled: bool },
    RemoveColumn { filled: bool, copied: bool },
}

#[cfg(verus_keep_ghost)]
verus! {
    pub(crate) closed spec fn names_definition_table(name: Seq<u8>) -> bool {
        name.len() >= 2 && (name[0] == 0x6f || name[0] == 0x6c) && name[1] == 0x3a
    }

    pub(crate) closed spec fn loses_recorded_values(change: Change) -> bool {
        match change {
            Change::Add | Change::RemoveIndex => false,
            Change::RemoveTable { derived, filled } => filled && !derived,
            Change::RemoveColumn { filled, copied } => filled && !copied,
        }
    }

    pub(crate) closed spec fn keeps_every_recorded_value(changes: Seq<Change>) -> bool {
        forall |i: int| 0 <= i < changes.len() ==> !loses_recorded_values(#[trigger] changes[i])
    }

    proof fn an_admitted_change_extends_a_lossless_series(changes: Seq<Change>, next: Change)
        ensures
            keeps_every_recorded_value(changes.push(next)) <==>
                keeps_every_recorded_value(changes) && !loses_recorded_values(next),
    {
        let longer = changes.push(next);
        if keeps_every_recorded_value(longer) {
            assert forall |i: int| 0 <= i < changes.len() implies
                !loses_recorded_values(#[trigger] changes[i]) by {
                assert(longer[i] == changes[i]);
            }
            assert(longer[changes.len() as int] == next);
        }
    }

    proof fn a_filled_table_of_records_is_never_removed(changes: Seq<Change>, at: int)
        requires
            keeps_every_recorded_value(changes),
            0 <= at < changes.len(),
        ensures
            changes[at] != (Change::RemoveTable { derived: false, filled: true }),
            changes[at] != (Change::RemoveColumn { filled: true, copied: false }),
    {}
}

#[cfg_attr(verus_keep_ghost, verus_spec(r => ensures
    r == !loses_recorded_values(change),
))]
pub(crate) const fn keeps_recorded_values(change: Change) -> bool {
    match change {
        Change::Add | Change::RemoveIndex => true,
        Change::RemoveTable { derived, filled } => derived || !filled,
        Change::RemoveColumn { filled, copied } => copied || !filled,
    }
}

#[cfg_attr(verus_keep_ghost, verus_spec(r => ensures
    r == names_definition_table(name@),
))]
pub(crate) fn is_definition_table(name: &[u8]) -> bool {
    match (name.first(), name.get(1)) {
        (Some(kind), Some(mark)) => (*kind == 0x6f || *kind == 0x6c) && *mark == 0x3a,
        _ => false,
    }
}

#[cfg_attr(verus_keep_ghost, verus_spec(r => ensures
    r == match found {
        None => Some(false),
        Some(one) => if one == 1 { Some(true) } else { None },
    },
))]
pub(crate) const fn probe_answer(found: Option<i64>) -> Option<bool> {
    match found {
        None => Some(false),
        Some(1_i64) => Some(true),
        Some(_) => None,
    }
}
