#[cfg(verus_keep_ghost)]
use vstd::prelude::*;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(verus_keep_ghost, verus_verify)]
pub(crate) enum Phase {
    Waiting,
    Claimed,
    Reported,
    Closed,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(verus_keep_ghost, verus_verify)]
pub(crate) enum Evidence {
    Nothing,
    Other,
    Success,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(verus_keep_ghost, verus_verify)]
pub(crate) struct Attempt {
    pub(crate) phase: Phase,
    pub(crate) evidence: Evidence,
    pub(crate) left: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(verus_keep_ghost, verus_verify)]
pub(crate) enum Step {
    Claim,
    Report,
    Close,
    LearnSuccess,
    LearnOther,
    Withdraw,
    Leave,
}

#[cfg(verus_keep_ghost)]
verus! {
    pub(crate) closed spec fn allowed_spec(now: Attempt, step: Step) -> bool {
        match step {
            Step::Claim | Step::Withdraw => now.phase is Waiting && !now.left,
            Step::Report => now.phase is Claimed && !now.left,
            Step::Close => (now.phase is Claimed || now.phase is Reported) && !now.left,
            Step::LearnSuccess => !(now.phase is Waiting) && !(now.evidence is Success),
            Step::LearnOther => !(now.phase is Waiting) && now.evidence is Nothing,
            Step::Leave => !now.left,
        }
    }

    pub(crate) closed spec fn after(now: Attempt, step: Step) -> Attempt {
        match step {
            Step::Claim => Attempt { phase: Phase::Claimed, ..now },
            Step::Report => Attempt { phase: Phase::Reported, ..now },
            Step::Close => Attempt { phase: Phase::Closed, ..now },
            Step::LearnSuccess => Attempt { evidence: Evidence::Success, ..now },
            Step::LearnOther => Attempt { evidence: Evidence::Other, ..now },
            Step::Withdraw | Step::Leave => Attempt { left: true, ..now },
        }
    }

    pub(crate) closed spec fn whole_spec(now: Attempt, held: bool) -> bool {
        &&& held == !(now.phase is Waiting)
        &&& now.evidence is Nothing || held
    }

    pub(crate) closed spec fn running_spec(now: Attempt, expires_at: Option<u64>, at: u64) -> bool {
        now.phase is Claimed && !now.left && expires_at is Some && at < expires_at->0
    }

    pub(crate) closed spec fn lease_spec(at: u64, expires_at: u64, most: u64) -> bool {
        at < expires_at && expires_at - at <= most
    }

    pub(crate) closed spec fn history(start: Attempt, steps: Seq<Step>) -> Option<Attempt>
        decreases steps.len()
    {
        if steps.len() == 0 { Some(start) } else {
            match history(start, steps.drop_last()) {
                Some(now) => if allowed_spec(now, steps.last()) { Some(after(now, steps.last())) } else { None },
                None => None,
            }
        }
    }

    pub(crate) closed spec fn taken(steps: Seq<Step>, step: Step) -> nat
        decreases steps.len()
    {
        if steps.len() == 0 { 0 } else {
            taken(steps.drop_last(), step) + (if steps.last() == step { 1nat } else { 0nat })
        }
    }

    pub(crate) closed spec fn untouched() -> Attempt {
        Attempt { phase: Phase::Waiting, evidence: Evidence::Nothing, left: false }
    }

    proof fn an_attempt_is_claimed_reported_and_withdrawn_at_most_once(steps: Seq<Step>)
        requires history(untouched(), steps) is Some,
        ensures
            taken(steps, Step::Claim) == (if history(untouched(), steps)->0.phase is Waiting { 0nat } else { 1nat }),
            taken(steps, Step::Report) <= taken(steps, Step::Claim),
            taken(steps, Step::Report) + taken(steps, Step::Withdraw) <= 1,
            whole_spec(history(untouched(), steps)->0, taken(steps, Step::Claim) == 1),
            taken(steps, Step::LearnSuccess) == (if history(untouched(), steps)->0.evidence is Success { 1nat } else { 0nat }),
            history(untouched(), steps)->0.phase is Claimed ==> taken(steps, Step::Report) == 0,
            !history(untouched(), steps)->0.left ==> taken(steps, Step::Withdraw) == 0,
            taken(steps, Step::Withdraw) == 1 ==> taken(steps, Step::Claim) == 0 && history(untouched(), steps)->0.left,
        decreases steps.len()
    {
        if steps.len() > 0 {
            an_attempt_is_claimed_reported_and_withdrawn_at_most_once(steps.drop_last());
        }
    }

    proof fn nothing_is_reported_after_the_end(now: Attempt, step: Step)
        requires now.left || now.phase is Closed || now.phase is Reported, allowed_spec(now, step),
        ensures !(step is Report), !allowed_spec(after(now, step), Step::Report),
    {}

    proof fn a_known_success_stays(now: Attempt, step: Step)
        requires now.evidence is Success, allowed_spec(now, step),
        ensures after(now, step).evidence is Success,
    {}

    proof fn a_claim_runs_at_once_and_ends_within_the_limit(at: u64, expires_at: u64, most: u64, later: u64)
        requires lease_spec(at, expires_at, most), later >= at + most,
        ensures
            running_spec(after(untouched(), Step::Claim), Some(expires_at), at),
            !running_spec(after(untouched(), Step::Claim), Some(expires_at), later),
    {}

    proof fn an_ended_claim_never_runs_again(now: Attempt, expires_at: Option<u64>, at: u64, later: u64)
        requires at <= later, !running_spec(now, expires_at, at), now.phase !is Waiting,
        ensures
            !running_spec(now, expires_at, later),
            forall|step: Step| allowed_spec(now, step) ==> !running_spec(after(now, step), expires_at, later),
    {}
}

#[must_use]
#[cfg_attr(verus_keep_ghost, verus_spec(r => ensures r == allowed_spec(now, step)))]
pub(crate) const fn allowed(now: Attempt, step: Step) -> bool {
    match (step, now.phase) {
        (Step::Claim | Step::Withdraw, Phase::Waiting)
        | (Step::Report, Phase::Claimed)
        | (Step::Close, Phase::Claimed | Phase::Reported)
        | (Step::Leave, _) => !now.left,
        (Step::LearnSuccess, Phase::Claimed | Phase::Reported | Phase::Closed) => {
            matches!(now.evidence, Evidence::Nothing | Evidence::Other)
        }
        (Step::LearnOther, Phase::Claimed | Phase::Reported | Phase::Closed) => {
            matches!(now.evidence, Evidence::Nothing)
        }
        (Step::Claim | Step::Withdraw, Phase::Claimed | Phase::Reported | Phase::Closed)
        | (Step::Report, Phase::Waiting | Phase::Reported | Phase::Closed)
        | (Step::Close, Phase::Waiting | Phase::Closed)
        | (Step::LearnSuccess | Step::LearnOther, Phase::Waiting) => false,
    }
}

#[must_use]
#[cfg_attr(verus_keep_ghost, verus_spec(r => ensures r == after(now, step)))]
pub(crate) const fn next(now: Attempt, step: Step) -> Attempt {
    let Attempt {
        phase,
        evidence,
        left,
    } = now;
    let (phase, evidence, left) = match step {
        Step::Claim => (Phase::Claimed, evidence, left),
        Step::Report => (Phase::Reported, evidence, left),
        Step::Close => (Phase::Closed, evidence, left),
        Step::LearnSuccess => (phase, Evidence::Success, left),
        Step::LearnOther => (phase, Evidence::Other, left),
        Step::Withdraw | Step::Leave => (phase, evidence, true),
    };
    Attempt {
        phase,
        evidence,
        left,
    }
}

#[must_use]
#[cfg_attr(verus_keep_ghost, verus_spec(r => ensures r == whole_spec(now, held)))]
pub(crate) const fn whole(now: Attempt, held: bool) -> bool {
    match now.phase {
        Phase::Waiting => !held && matches!(now.evidence, Evidence::Nothing),
        Phase::Claimed | Phase::Reported | Phase::Closed => held,
    }
}

#[must_use]
#[cfg_attr(verus_keep_ghost, verus_spec(r => ensures r == running_spec(now, expires_at, at)))]
pub(crate) const fn running(now: Attempt, expires_at: Option<u64>, at: u64) -> bool {
    match (now.phase, expires_at) {
        (Phase::Claimed, Some(expires_at)) => !now.left && at < expires_at,
        (Phase::Waiting | Phase::Claimed | Phase::Reported | Phase::Closed, _) => false,
    }
}

#[must_use]
#[cfg_attr(verus_keep_ghost, verus_spec(r => ensures r == lease_spec(at, expires_at, most)))]
pub(crate) const fn lease_fits(at: u64, expires_at: u64, most: u64) -> bool {
    match expires_at.checked_sub(at) {
        Some(lease) => lease != 0 && lease <= most,
        None => false,
    }
}

#[must_use]
#[cfg_attr(verus_keep_ghost, verus_spec(r => ensures
    r == (earlier is None || earlier->0 < generation),
))]
pub(crate) const fn follows(earlier: Option<u64>, generation: u64) -> bool {
    match earlier {
        None => true,
        Some(earlier) => earlier < generation,
    }
}
