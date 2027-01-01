#![deny(clippy::default_numeric_fallback)]

#[cfg(verus_keep_ghost)]
use vstd::prelude::*;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(
    not(verus_keep_ghost),
    derive(serde::Serialize, serde::Deserialize),
    serde(rename_all = "camelCase")
)]
#[cfg_attr(verus_keep_ghost, verus_verify)]
#[doc = "`pub enum Stage`"]
pub enum Stage {
    #[doc = "`Requested`"]
    Requested,
    #[doc = "`Ready`"]
    Ready,
    #[doc = "`Discarding`"]
    Discarding,
    #[doc = "`Discarded`"]
    Discarded,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(
    not(verus_keep_ghost),
    derive(serde::Serialize, serde::Deserialize),
    serde(rename_all = "camelCase")
)]
#[cfg_attr(verus_keep_ghost, verus_verify)]
#[doc = "`pub enum Step`"]
pub enum Step {
    #[doc = "`Request`"]
    Request,
    #[doc = "`Ready`"]
    Ready,
    #[doc = "`Discard`"]
    Discard,
    #[doc = "`Discarded`"]
    Discarded,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(verus_keep_ghost, verus_verify)]
#[doc = "`pub enum Tidy`"]
pub enum Tidy {
    #[doc = "`Keep`"]
    Keep,
    #[doc = "`Resume`"]
    Resume,
    #[doc = "`Discard`"]
    Discard,
    #[doc = "`Destroy`"]
    Destroy,
    #[doc = "`Lost`"]
    Lost,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(verus_keep_ghost, verus_verify)]
pub(crate) enum Touch {
    List,
    Copy,
    Destroy,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(verus_keep_ghost, verus_verify)]
pub(crate) struct Asked {
    pub(crate) at: u64,
    pub(crate) every: u64,
    pub(crate) until: Option<u64>,
}

#[cfg(verus_keep_ghost)]
verus! {
    pub(crate) closed spec fn advance_spec(held: Option<Stage>, step: Step) -> Option<Stage> {
        match (held, step) {
            (None, Step::Request) => Some(Stage::Requested),
            (Some(Stage::Requested), Step::Request) => Some(Stage::Requested),
            (Some(Stage::Ready), Step::Request) => Some(Stage::Ready),
            (Some(Stage::Requested), Step::Ready) => Some(Stage::Ready),
            (Some(Stage::Ready), Step::Ready) => Some(Stage::Ready),
            (Some(Stage::Discarded), Step::Discard) => Some(Stage::Discarded),
            (Some(_), Step::Discard) => Some(Stage::Discarding),
            (Some(Stage::Discarding), Step::Discarded) => Some(Stage::Discarded),
            (Some(Stage::Discarded), Step::Discarded) => Some(Stage::Discarded),
            _ => None,
        }
    }

    pub(crate) closed spec fn tidy_spec(stage: Stage, present: bool, expired: bool) -> Tidy {
        match stage {
            Stage::Requested => if expired { Tidy::Discard } else { Tidy::Resume },
            Stage::Ready => if expired { Tidy::Discard } else if present { Tidy::Keep } else { Tidy::Lost },
            Stage::Discarding => Tidy::Discard,
            Stage::Discarded => if present { Tidy::Destroy } else { Tidy::Keep },
        }
    }

    pub(crate) closed spec fn after(held: Option<Stage>, steps: Seq<Step>) -> Option<Stage>
        decreases steps.len()
    {
        if steps.len() == 0 { held } else {
            let before = after(held, steps.drop_last());
            match advance_spec(before, steps.last()) { Some(next) => Some(next), None => before }
        }
    }

    pub(crate) closed spec fn may_rest_spec(asked: Asked, same: bool, now_ms: u64) -> bool {
        &&& same
        &&& asked.at <= now_ms < asked.at + asked.every
        &&& (asked.until matches Some(until) ==> now_ms < until)
    }

    proof fn every_cell_is_asked_again(asked: Asked, same: bool, now_ms: u64)
        requires now_ms >= asked.at + asked.every,
        ensures !may_rest_spec(asked, same, now_ms),
    {}

    proof fn a_changed_or_expired_cell_is_asked_now(asked: Asked, same: bool, now_ms: u64)
        requires !same || (asked.until matches Some(until) && until <= now_ms),
        ensures !may_rest_spec(asked, same, now_ms),
    {}

    proof fn a_cell_just_asked_may_rest(asked: Asked)
        requires asked.every > 0, asked.until is None,
        ensures may_rest_spec(asked, true, asked.at),
    {}

    pub(crate) closed spec fn may_touch_spec(touch: Touch, copied: bool) -> bool {
        match touch {
            Touch::List => true,
            Touch::Copy => !copied,
            Touch::Destroy => copied,
        }
    }

    proof fn a_home_is_never_destroyed()
        ensures !may_touch_spec(Touch::Destroy, false), may_touch_spec(Touch::Destroy, true),
    {}

    proof fn a_copy_is_never_copied()
        ensures !may_touch_spec(Touch::Copy, true), may_touch_spec(Touch::Copy, false),
    {}

    pub(crate) closed spec fn code_spec(stage: Stage) -> i64 {
        match stage {
            Stage::Requested => 1,
            Stage::Ready => 2,
            Stage::Discarding => 3,
            Stage::Discarded => 4,
        }
    }

    pub(crate) closed spec fn stage_of_spec(code: i64) -> Option<Stage> {
        if code == 1 { Some(Stage::Requested) }
        else if code == 2 { Some(Stage::Ready) }
        else if code == 3 { Some(Stage::Discarding) }
        else if code == 4 { Some(Stage::Discarded) }
        else { None }
    }

    proof fn a_kept_stage_reads_back(stage: Stage)
        ensures stage_of_spec(code_spec(stage)) == Some(stage),
    {}

    pub(crate) closed spec fn gone(held: Option<Stage>) -> bool {
        held == Some(Stage::Discarding) || held == Some(Stage::Discarded)
    }

    proof fn a_discard_is_final(held: Option<Stage>, steps: Seq<Step>)
        requires gone(held),
        ensures gone(after(held, steps)),
        decreases steps.len()
    {
        if steps.len() > 0 { a_discard_is_final(held, steps.drop_last()); }
    }

    proof fn a_destroyed_fork_stays_destroyed(steps: Seq<Step>)
        ensures after(Some(Stage::Discarded), steps) == Some(Stage::Discarded),
        decreases steps.len()
    {
        if steps.len() > 0 { a_destroyed_fork_stays_destroyed(steps.drop_last()); }
    }

    proof fn nothing_is_known_before_a_request(steps: Seq<Step>)
        requires forall|i: int| 0 <= i < steps.len() ==> (#[trigger] steps[i]) != Step::Request,
        ensures after(None, steps) is None,
        decreases steps.len()
    {
        if steps.len() > 0 {
            let rest = steps.drop_last();
            assert forall|i: int| 0 <= i < rest.len() implies (#[trigger] rest[i]) != Step::Request by {
                assert(rest[i] == steps[i]);
            }
            nothing_is_known_before_a_request(rest);
            assert(steps.last() == steps[steps.len() - 1]);
        }
    }

    proof fn a_repeat_changes_nothing(held: Option<Stage>, step: Step)
        ensures match advance_spec(held, step) {
            Some(next) => advance_spec(Some(next), step) == Some(next),
            None => true,
        },
    {}

    proof fn a_kept_fork_is_never_destroyed(present: bool)
        ensures
            !(tidy_spec(Stage::Ready, present, false) is Destroy),
            !(tidy_spec(Stage::Ready, present, false) is Discard),
            !(tidy_spec(Stage::Requested, present, false) is Destroy),
            !(tidy_spec(Stage::Requested, present, false) is Discard),
    {}

    proof fn a_late_copy_is_removed(expired: bool)
        ensures tidy_spec(Stage::Discarded, true, expired) is Destroy,
    {}

    proof fn a_fork_can_be_made_and_removed()
        ensures
            after(None, seq![Step::Request, Step::Ready]) == Some(Stage::Ready),
            after(None, seq![Step::Request, Step::Ready, Step::Discard, Step::Discarded])
                == Some(Stage::Discarded),
    {
        reveal_with_fuel(after, 5);
        let made = seq![Step::Request, Step::Ready];
        assert(made.drop_last() =~= seq![Step::Request]);
        assert(seq![Step::Request].drop_last() =~= Seq::<Step>::empty());
        let removed = seq![Step::Request, Step::Ready, Step::Discard, Step::Discarded];
        assert(removed.drop_last() =~= seq![Step::Request, Step::Ready, Step::Discard]);
        assert(removed.drop_last().drop_last() =~= made);
    }
}

#[must_use]
#[cfg_attr(verus_keep_ghost, verus_spec(r => ensures r == advance_spec(held, step)))]
pub(crate) const fn advance(held: Option<Stage>, step: Step) -> Option<Stage> {
    match (held, step) {
        (None | Some(Stage::Requested), Step::Request) => Some(Stage::Requested),
        (Some(Stage::Ready), Step::Request)
        | (Some(Stage::Requested | Stage::Ready), Step::Ready) => Some(Stage::Ready),
        (Some(Stage::Requested | Stage::Ready | Stage::Discarding), Step::Discard) => {
            Some(Stage::Discarding)
        }
        (Some(Stage::Discarded), Step::Discard)
        | (Some(Stage::Discarding | Stage::Discarded), Step::Discarded) => Some(Stage::Discarded),
        (None, Step::Ready | Step::Discard | Step::Discarded)
        | (Some(Stage::Discarding | Stage::Discarded), Step::Request | Step::Ready)
        | (Some(Stage::Requested | Stage::Ready), Step::Discarded) => None,
    }
}

#[must_use]
#[cfg_attr(verus_keep_ghost, verus_spec(r => ensures r == tidy_spec(stage, present, expired)))]
pub(crate) const fn tidy(stage: Stage, present: bool, expired: bool) -> Tidy {
    match (stage, present, expired) {
        (Stage::Requested | Stage::Ready, _, true) | (Stage::Discarding, _, _) => Tidy::Discard,
        (Stage::Requested, _, false) => Tidy::Resume,
        (Stage::Ready, true, false) | (Stage::Discarded, false, _) => Tidy::Keep,
        (Stage::Ready, false, false) => Tidy::Lost,
        (Stage::Discarded, true, _) => Tidy::Destroy,
    }
}

#[must_use]
#[cfg_attr(verus_keep_ghost, verus_spec(r => ensures r == may_rest_spec(asked, same, now_ms)))]
pub(crate) const fn may_rest(asked: Asked, same: bool, now_ms: u64) -> bool {
    let unexpired = match asked.until {
        Some(until) => now_ms < until,
        None => true,
    };
    let recent = match now_ms.checked_sub(asked.at) {
        Some(age) => age < asked.every,
        None => false,
    };
    same && unexpired && recent
}

#[must_use]
#[cfg_attr(verus_keep_ghost, verus_spec(r => ensures r == may_touch_spec(touch, copied)))]
pub(crate) const fn may_touch(touch: Touch, copied: bool) -> bool {
    match touch {
        Touch::List => true,
        Touch::Copy => !copied,
        Touch::Destroy => copied,
    }
}

#[must_use]
#[cfg_attr(verus_keep_ghost, verus_spec(r => ensures r == code_spec(stage)))]
pub(crate) const fn code(stage: Stage) -> i64 {
    match stage {
        Stage::Requested => 1,
        Stage::Ready => 2,
        Stage::Discarding => 3,
        Stage::Discarded => 4,
    }
}

#[must_use]
#[cfg_attr(verus_keep_ghost, verus_spec(r => ensures r == stage_of_spec(code)))]
pub(crate) const fn stage_of(code: i64) -> Option<Stage> {
    match code {
        1 => Some(Stage::Requested),
        2 => Some(Stage::Ready),
        3 => Some(Stage::Discarding),
        4 => Some(Stage::Discarded),
        _ => None,
    }
}
