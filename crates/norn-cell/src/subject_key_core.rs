#![deny(clippy::default_numeric_fallback)]

#[cfg(verus_keep_ghost)]
use vstd::prelude::*;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(verus_keep_ghost, verus_verify)]
pub(crate) enum KeyState {
    Absent,
    Active,
    Suspended { until: u64 },
    Destroying { recoverable_until: u64 },
    Destroyed { recoverable_until: u64 },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(verus_keep_ghost, verus_verify)]
pub(crate) enum KeyMove {
    Keep,
    Suspend { now: u64, until: u64 },
    Cancel { now: u64 },
    Begin { now: u64 },
    Deleted { at: u64, backups_kept: u64 },
    Back,
}

#[cfg(verus_keep_ghost)]
verus! {
    pub(crate) closed spec fn moved_spec(state: KeyState, by: KeyMove) -> Option<KeyState> {
        match (state, by) {
            (KeyState::Absent, KeyMove::Keep) => Some(KeyState::Active),
            (KeyState::Absent, KeyMove::Begin { .. }) => Some(KeyState::Destroying { recoverable_until: 0 }),
            (KeyState::Active, KeyMove::Suspend { now, until }) =>
                if now + 604_800_000 <= until && until <= now + 1_209_600_000 {
                    Some(KeyState::Suspended { until })
                } else {
                    None
                },
            (KeyState::Suspended { until }, KeyMove::Cancel { now }) =>
                if now < until { Some(KeyState::Active) } else { None },
            (KeyState::Suspended { until }, KeyMove::Begin { now }) =>
                if until <= now { Some(KeyState::Destroying { recoverable_until: 0 }) } else { None },
            (KeyState::Destroying { recoverable_until }, KeyMove::Deleted { at, backups_kept }) =>
                if at + backups_kept > u64::MAX {
                    None
                } else if at + backups_kept > recoverable_until {
                    Some(KeyState::Destroyed { recoverable_until: (at + backups_kept) as u64 })
                } else {
                    Some(KeyState::Destroyed { recoverable_until })
                },
            (KeyState::Destroyed { recoverable_until }, KeyMove::Back) =>
                Some(KeyState::Destroying { recoverable_until }),
            _ => None,
        }
    }

    pub(crate) closed spec fn after(from: KeyState, moves: Seq<KeyMove>) -> KeyState
        decreases moves.len()
    {
        if moves.len() == 0 {
            from
        } else {
            let before = after(from, moves.drop_last());
            match moved_spec(before, moves.last()) {
                Some(state) => state,
                None => before,
            }
        }
    }

    pub(crate) closed spec fn recoverable(state: KeyState) -> int {
        match state {
            KeyState::Destroying { recoverable_until } | KeyState::Destroyed { recoverable_until } =>
                recoverable_until as int,
            _ => -1,
        }
    }

    pub(crate) closed spec fn ending(state: KeyState) -> bool {
        state is Destroying || state is Destroyed
    }

    pub(crate) closed spec fn may_ask_spec(waiting: nat) -> bool {
        waiting < 100
    }

    proof fn one_person_never_has_more_than_a_hundred_waiting(waiting: nat)
        requires waiting <= 100, may_ask_spec(waiting),
        ensures waiting + 1 <= 100,
    {}

    pub(crate) closed spec fn looked_spec(checked_at: u64, now: u64, doubted: bool) -> bool {
        !doubted && now - checked_at <= 87_300_000
    }

    proof fn an_erasure_in_doubt_is_never_shown_as_erased(
        state: KeyState, checked_at: u64, now: u64, checked: bool, shown: bool,
    )
        requires
            checked == looked_spec(checked_at, now, true),
            shown == (checked && (state matches KeyState::Destroyed { recoverable_until } && recoverable_until <= now)),
        ensures !shown,
    {}

    pub(crate) closed spec fn waits_spec(state: KeyState) -> bool {
        !(state is Absent || state is Active)
    }

    proof fn every_started_deletion_is_on_the_list(state: KeyState)
        requires ending(state),
        ensures waits_spec(state),
    {}

    proof fn a_key_leaves_the_list_only_by_being_kept(state: KeyState, by: KeyMove)
        requires waits_spec(state), moved_spec(state, by) matches Some(next) && !waits_spec(next),
        ensures by is Cancel, state is Suspended,
    {}

    proof fn a_started_deletion_never_opens_again(from: KeyState, moves: Seq<KeyMove>)
        requires ending(from),
        ensures
            ending(after(from, moves)),
            recoverable(from) <= recoverable(after(from, moves)),
        decreases moves.len(),
    {
        if moves.len() > 0 {
            a_started_deletion_never_opens_again(from, moves.drop_last());
        }
    }

    proof fn a_key_seen_again_is_dated_by_its_last_deletion(
        state: KeyState, at: u64, backups_kept: u64, back: KeyState, gone: KeyState,
    )
        requires
            moved_spec(state, KeyMove::Back) == Some(back),
            moved_spec(back, KeyMove::Deleted { at, backups_kept }) == Some(gone),
        ensures
            !(back is Destroyed),
            at + backups_kept <= recoverable(gone),
            recoverable(state) <= recoverable(gone),
    {}

    proof fn a_record_takes_a_key_once(from: KeyState, moves: Seq<KeyMove>)
        requires !(from is Absent),
        ensures
            !(after(from, moves) is Absent),
            moved_spec(after(from, moves), KeyMove::Keep) is None,
        decreases moves.len(),
    {
        if moves.len() > 0 {
            a_record_takes_a_key_once(from, moves.drop_last());
        }
    }

    proof fn a_key_in_use_is_deleted_only_after_its_wait(
        asked: u64, until: u64, begun: u64, next: KeyState, last: KeyState,
    )
        requires
            moved_spec(KeyState::Active, KeyMove::Suspend { now: asked, until }) == Some(next),
            moved_spec(next, KeyMove::Begin { now: begun }) == Some(last),
        ensures
            last is Destroying,
            begun >= asked + 604_800_000,
            moved_spec(next, KeyMove::Cancel { now: begun }) is None,
    {}

    proof fn only_a_wait_or_a_record_without_a_key_leads_to_deletion(state: KeyState, by: KeyMove)
        requires !ending(state), moved_spec(state, by) matches Some(next) && ending(next),
        ensures by is Begin, state is Suspended || state is Absent,
    {}
}

#[cfg_attr(verus_keep_ghost, verus_spec(r => ensures r == moved_spec(state, by)))]
pub(crate) const fn moved(state: KeyState, by: KeyMove) -> Option<KeyState> {
    match (state, by) {
        (KeyState::Absent, KeyMove::Keep) => Some(KeyState::Active),
        (KeyState::Absent, KeyMove::Begin { .. }) => Some(KeyState::Destroying {
            recoverable_until: 0,
        }),
        (KeyState::Active, KeyMove::Suspend { now, until }) => match until.checked_sub(now) {
            Some(wait) if wait >= 604_800_000 && wait <= 1_209_600_000 => {
                Some(KeyState::Suspended { until })
            }
            _ => None,
        },
        (KeyState::Suspended { until }, KeyMove::Cancel { now }) => {
            if now < until {
                Some(KeyState::Active)
            } else {
                None
            }
        }
        (KeyState::Suspended { until }, KeyMove::Begin { now }) => {
            if until <= now {
                Some(KeyState::Destroying {
                    recoverable_until: 0,
                })
            } else {
                None
            }
        }
        (KeyState::Destroying { recoverable_until }, KeyMove::Deleted { at, backups_kept }) => {
            match at.checked_add(backups_kept) {
                Some(later) if later > recoverable_until => Some(KeyState::Destroyed {
                    recoverable_until: later,
                }),
                Some(_) => Some(KeyState::Destroyed { recoverable_until }),
                None => None,
            }
        }
        (KeyState::Destroyed { recoverable_until }, KeyMove::Back) => {
            Some(KeyState::Destroying { recoverable_until })
        }
        _ => None,
    }
}

#[cfg_attr(verus_keep_ghost, verus_spec(r => ensures r == may_ask_spec(waiting as nat)))]
pub(crate) const fn may_ask(waiting: usize) -> bool {
    waiting < 100
}

#[cfg_attr(verus_keep_ghost, verus_spec(r => ensures r == looked_spec(checked_at, now, doubted)))]
pub(crate) const fn looked(checked_at: u64, now: u64, doubted: bool) -> bool {
    match now.checked_sub(checked_at) {
        Some(since) => !doubted && since <= 87_300_000,
        None => !doubted,
    }
}

#[cfg_attr(verus_keep_ghost, verus_spec(r => ensures r == waits_spec(state)))]
pub(crate) const fn waits(state: KeyState) -> bool {
    !matches!(state, KeyState::Absent | KeyState::Active)
}

#[cfg_attr(verus_keep_ghost, verus_spec(r => ensures
    r == (checked && (state matches KeyState::Destroyed { recoverable_until } && recoverable_until <= now)),
))]
pub(crate) const fn erased(state: KeyState, checked: bool, now: u64) -> bool {
    match state {
        KeyState::Destroyed { recoverable_until } => checked && recoverable_until <= now,
        KeyState::Absent
        | KeyState::Active
        | KeyState::Suspended { .. }
        | KeyState::Destroying { .. } => false,
    }
}
