#[cfg(verus_keep_ghost)]
use vstd::prelude::*;

#[cfg_attr(verus_keep_ghost, verus_verify)]
pub enum Route<R> {
    Stage,
    Reuse(R),
    Conflict,
}

#[cfg(verus_keep_ghost)]
verus! {
    pub open spec fn route<A, R>(
        prior: Option<(Seq<A>, R)>, incoming: Seq<A>, expected: nat, current: nat,
    ) -> Route<R> {
        match prior {
            Some((digest, receipt)) => if digest == incoming {
                Route::Reuse(receipt)
            } else {
                Route::Conflict
            },
            None => if expected == current { Route::Stage } else { Route::Conflict },
        }
    }
}

#[cfg_attr(verus_keep_ghost, verus_spec(result => ensures
    forall |expected: nat, current: nat|
        #[trigger] route(Some((recorded@, receipt)), incoming@, expected, current) == result,
))]
pub(crate) fn replay<R>(recorded: &str, incoming: &str, receipt: R) -> Route<R> {
    if recorded == incoming {
        Route::Reuse(receipt)
    } else {
        Route::Conflict
    }
}

#[cfg_attr(verus_keep_ghost, verus_spec(result => ensures
    result == route::<u8, ()>(None, Seq::empty(), expected as nat, current as nat),
))]
pub(crate) fn fresh(expected: u64, current: u64) -> Route<()> {
    if current == expected {
        Route::Stage
    } else {
        Route::Conflict
    }
}
