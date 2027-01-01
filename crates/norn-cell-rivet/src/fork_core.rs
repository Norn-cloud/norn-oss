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

#[cfg(verus_keep_ghost)]
verus! {
    pub open spec fn advance_spec(held: Option<Stage>, step: Step) -> Option<Stage> {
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

    pub open spec fn tidy_spec(stage: Stage, present: bool, expired: bool) -> Tidy {
        match stage {
            Stage::Requested => if expired { Tidy::Discard } else { Tidy::Resume },
            Stage::Ready => if expired { Tidy::Discard } else if present { Tidy::Keep } else { Tidy::Lost },
            Stage::Discarding => Tidy::Discard,
            Stage::Discarded => if present { Tidy::Destroy } else { Tidy::Keep },
        }
    }

    pub open spec fn after(held: Option<Stage>, steps: Seq<Step>) -> Option<Stage>
        decreases steps.len()
    {
        if steps.len() == 0 { held } else {
            let before = after(held, steps.drop_last());
            match advance_spec(before, steps.last()) { Some(next) => Some(next), None => before }
        }
    }

    pub open spec fn gone(held: Option<Stage>) -> bool {
        held == Some(Stage::Discarding) || held == Some(Stage::Discarded)
    }

    pub proof fn a_discard_is_final(held: Option<Stage>, steps: Seq<Step>)
        requires gone(held),
        ensures gone(after(held, steps)),
        decreases steps.len()
    {
        if steps.len() > 0 { a_discard_is_final(held, steps.drop_last()); }
    }

    pub proof fn a_destroyed_fork_stays_destroyed(steps: Seq<Step>)
        ensures after(Some(Stage::Discarded), steps) == Some(Stage::Discarded),
        decreases steps.len()
    {
        if steps.len() > 0 { a_destroyed_fork_stays_destroyed(steps.drop_last()); }
    }

    pub proof fn nothing_is_known_before_a_request(steps: Seq<Step>)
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

    pub proof fn a_repeat_changes_nothing(held: Option<Stage>, step: Step)
        ensures match advance_spec(held, step) {
            Some(next) => advance_spec(Some(next), step) == Some(next),
            None => true,
        },
    {}

    pub proof fn a_kept_fork_is_never_destroyed(present: bool)
        ensures
            !(tidy_spec(Stage::Ready, present, false) is Destroy),
            !(tidy_spec(Stage::Ready, present, false) is Discard),
            !(tidy_spec(Stage::Requested, present, false) is Destroy),
            !(tidy_spec(Stage::Requested, present, false) is Discard),
    {}

    pub proof fn a_late_copy_is_removed(expired: bool)
        ensures tidy_spec(Stage::Discarded, true, expired) is Destroy,
    {}

    pub proof fn a_fork_can_be_made_and_removed()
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
#[doc = "`pub const fn advance(held: Option<Stage>, step: Step) -> Option<Stage>`"]
pub const fn advance(held: Option<Stage>, step: Step) -> Option<Stage> {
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
#[doc = "`pub const fn tidy(stage: Stage, present: bool, expired: bool) -> Tidy`"]
pub const fn tidy(stage: Stage, present: bool, expired: bool) -> Tidy {
    match (stage, present, expired) {
        (Stage::Requested | Stage::Ready, _, true) | (Stage::Discarding, _, _) => Tidy::Discard,
        (Stage::Requested, _, false) => Tidy::Resume,
        (Stage::Ready, true, false) | (Stage::Discarded, false, _) => Tidy::Keep,
        (Stage::Ready, false, false) => Tidy::Lost,
        (Stage::Discarded, true, _) => Tidy::Destroy,
    }
}
