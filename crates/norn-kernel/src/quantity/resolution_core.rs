#![deny(clippy::default_numeric_fallback)]

#[cfg(verus_keep_ghost)]
use vstd::prelude::*;

#[cfg_attr(
    not(verus_keep_ghost),
    derive(Debug, PartialEq, Eq, PartialOrd, Ord, Hash, serde::Serialize)
)]
#[derive(Clone, Copy)]
#[cfg_attr(not(verus_keep_ghost), serde(rename_all = "snake_case"))]
#[cfg_attr(verus_keep_ghost, verus_verify)]
pub enum ReservationStatus {
    Open,
    Posted,
    Void,
    Expired,
}

#[cfg_attr(not(verus_keep_ghost), derive(Debug, PartialEq, Eq))]
#[derive(Clone, Copy)]
#[cfg_attr(verus_keep_ghost, verus_verify)]
pub(crate) enum Action {
    Post,
    Void,
    Expire,
}

#[cfg_attr(not(verus_keep_ghost), derive(Debug, PartialEq, Eq))]
#[derive(Clone, Copy)]
#[cfg_attr(verus_keep_ghost, verus_verify)]
pub(crate) enum Refusal {
    Terminal,
    Expired,
    NotExpired,
    InvalidPostingId,
}

#[cfg(verus_keep_ghost)]
verus! {
    pub(crate) closed spec fn expected_decision(
        status: ReservationStatus,
        action: Action,
        now: u64,
        deadline: u64,
        posting_id_valid: bool,
    ) -> Result<ReservationStatus, Refusal> {
        if status != ReservationStatus::Open {
            Err(Refusal::Terminal)
        } else {
            let expired = now >= deadline;
            match action {
                Action::Expire => {
                    if expired {
                        Ok(ReservationStatus::Expired)
                    } else {
                        Err(Refusal::NotExpired)
                    }
                }
                Action::Void => {
                    if expired {
                        Err(Refusal::Expired)
                    } else {
                        Ok(ReservationStatus::Void)
                    }
                }
                Action::Post => {
                    if expired {
                        Err(Refusal::Expired)
                    } else if !posting_id_valid {
                        Err(Refusal::InvalidPostingId)
                    } else {
                        Ok(ReservationStatus::Posted)
                    }
                }
            }
        }
    }

    pub(crate) closed spec fn expected_finish(
        target: ReservationStatus,
        complete: bool,
    ) -> ReservationStatus {
        if complete { target } else { ReservationStatus::Open }
    }

    pub(crate) closed spec fn step(
        status: ReservationStatus,
        deadline: u64,
        attempt: (Action, u64, bool, bool),
    ) -> ReservationStatus {
        match expected_decision(status, attempt.0, attempt.1, deadline, attempt.2) {
            Ok(target) => expected_finish(target, attempt.3),
            Err(_) => status,
        }
    }

    pub(crate) closed spec fn run(
        status: ReservationStatus,
        deadline: u64,
        attempts: Seq<(Action, u64, bool, bool)>,
    ) -> ReservationStatus
        decreases attempts.len(),
    {
        if attempts.len() == 0 {
            status
        } else {
            run(step(status, deadline, attempts[0]), deadline, attempts.drop_first())
        }
    }

    pub(crate) closed spec fn successful_closes(
        status: ReservationStatus,
        deadline: u64,
        attempts: Seq<(Action, u64, bool, bool)>,
    ) -> nat
        decreases attempts.len(),
    {
        if attempts.len() == 0 {
            0
        } else {
            let attempt = attempts[0];
            let accepted = expected_decision(status, attempt.0, attempt.1, deadline, attempt.2) is Ok;
            let count = if attempt.3 && accepted { 1nat } else { 0nat };
            count + successful_closes(
                step(status, deadline, attempt), deadline, attempts.drop_first(),
            )
        }
    }

    pub(crate) closed spec fn accepted(action: Action, now: u64, deadline: u64, valid: bool) -> bool {
        expected_decision(ReservationStatus::Open, action, now, deadline, valid) is Ok
    }

    #[verifier::verify]
    pub(crate) proof fn terminal_status_refuses_every_attempt(
        status: ReservationStatus,
        deadline: u64,
        attempts: Seq<(Action, u64, bool, bool)>,
    )
        requires status != ReservationStatus::Open,
        ensures
            run(status, deadline, attempts) == status,
            successful_closes(status, deadline, attempts) == 0,
        decreases attempts.len(),
    {
        if attempts.len() > 0 {
            let attempt = attempts[0];
            assert(expected_decision(status, attempt.0, attempt.1, deadline, attempt.2) is Err);
            assert(step(status, deadline, attempt) == status);
            terminal_status_refuses_every_attempt(status, deadline, attempts.drop_first());
        }
    }

    #[verifier::verify]
    pub(crate) proof fn one_successful_full_resolution_at_most(
        status: ReservationStatus,
        deadline: u64,
        attempts: Seq<(Action, u64, bool, bool)>,
    )
        ensures successful_closes(status, deadline, attempts) <= 1,
        decreases attempts.len(),
    {
        if attempts.len() > 0 {
            let attempt = attempts[0];
            let decision = expected_decision(status, attempt.0, attempt.1, deadline, attempt.2);
            let next = step(status, deadline, attempt);
            let count = if attempt.3 && decision is Ok { 1nat } else { 0nat };
            assert(successful_closes(status, deadline, attempts)
                == count + successful_closes(next, deadline, attempts.drop_first()));
            if count == 1 {
                assert(attempt.3);
                assert(decision is Ok);
                assert(next != ReservationStatus::Open);
                terminal_status_refuses_every_attempt(next, deadline, attempts.drop_first());
                assert(successful_closes(next, deadline, attempts.drop_first()) == 0);
            } else {
                one_successful_full_resolution_at_most(next, deadline, attempts.drop_first());
            }
        }
    }

    #[verifier::verify]
    pub(crate) proof fn partial_resolution_preserves_open_right(
        action: Action,
        now: u64,
        deadline: u64,
        valid: bool,
    )
        requires accepted(action, now, deadline, valid),
        ensures step(ReservationStatus::Open, deadline, (action, now, valid, false))
            == ReservationStatus::Open,
    {
        assert(step(ReservationStatus::Open, deadline, (action, now, valid, false))
            == ReservationStatus::Open);
    }

    #[verifier::verify]
    pub(crate) proof fn expiry_and_posting_domains_are_disjoint(
        now: u64,
        deadline: u64,
        valid: bool,
    )
        ensures
            accepted(Action::Expire, now, deadline, valid)
                ==> !accepted(Action::Post, now, deadline, valid)
                    && !accepted(Action::Void, now, deadline, valid),
    {}
}

#[cfg_attr(verus_keep_ghost, verus_spec(
    result => ensures result == expected_decision(status, action, now, deadline, posting_id_valid),
))]
pub(crate) const fn decide(
    status: ReservationStatus,
    action: Action,
    now: u64,
    deadline: u64,
    posting_id_valid: bool,
) -> Result<ReservationStatus, Refusal> {
    if !matches!(status, ReservationStatus::Open) {
        return Err(Refusal::Terminal);
    }
    let expired = now >= deadline;
    match action {
        Action::Expire => {
            if expired {
                Ok(ReservationStatus::Expired)
            } else {
                Err(Refusal::NotExpired)
            }
        }
        Action::Void => {
            if expired {
                Err(Refusal::Expired)
            } else {
                Ok(ReservationStatus::Void)
            }
        }
        Action::Post => {
            if expired {
                Err(Refusal::Expired)
            } else if !posting_id_valid {
                Err(Refusal::InvalidPostingId)
            } else {
                Ok(ReservationStatus::Posted)
            }
        }
    }
}

#[cfg_attr(verus_keep_ghost, verus_spec(
    result => ensures result == expected_finish(target, complete),
))]
pub(crate) const fn finish(target: ReservationStatus, complete: bool) -> ReservationStatus {
    if complete {
        target
    } else {
        ReservationStatus::Open
    }
}
