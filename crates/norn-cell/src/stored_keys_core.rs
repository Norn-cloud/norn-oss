#[cfg(verus_keep_ghost)]
use vstd::prelude::*;

#[cfg(verus_keep_ghost)]
verus! {
    pub(crate) closed spec fn admitted(was: Option<i64>, now: i64) -> bool {
        now <= 1 || match was {
            Some(count) => now <= count,
            None => false,
        }
    }

    pub(crate) closed spec fn current(first: i64, saves: Seq<i64>) -> i64 {
        if saves.len() == 0 { first } else { saves.last() }
    }

    pub(crate) closed spec fn admitted_run(first: i64, saves: Seq<i64>) -> bool
        decreases saves.len(),
    {
        saves.len() == 0 || (admitted_run(first, saves.drop_last())
            && admitted(Some(current(first, saves.drop_last())), saves.last()))
    }

    #[verifier::verify]
    pub(crate) proof fn admitted_saves_never_share_more(first: i64, saves: Seq<i64>)
        requires admitted_run(first, saves),
        ensures current(first, saves) <= 1 || current(first, saves) <= first,
        decreases saves.len(),
    {
        if saves.len() > 0 {
            admitted_saves_never_share_more(first, saves.drop_last());
        }
    }
}

#[cfg_attr(verus_keep_ghost, verus_spec(r => ensures
    r == (count > 1),
))]
pub(crate) const fn is_shared(count: i64) -> bool {
    count > 1
}

#[cfg_attr(verus_keep_ghost, verus_spec(r => ensures
    r == admitted(was, now),
))]
pub(crate) const fn admits(was: Option<i64>, now: i64) -> bool {
    if now <= 1 {
        return true;
    }
    match was {
        Some(count) => now <= count,
        None => false,
    }
}

#[cfg_attr(verus_keep_ghost, verus_spec(r => ensures
    r == (stated && (derived ==> trusted)),
))]
pub(crate) const fn stands(stated: bool, derived: bool, trusted: bool) -> bool {
    stated && (!derived || trusted)
}
