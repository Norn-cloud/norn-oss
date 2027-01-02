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
#[doc = "`pub enum Decision`"]
pub enum Decision {
    #[doc = "`Pending`"]
    Pending,
    #[doc = "`Committed`"]
    Committed,
    #[doc = "`Aborted`"]
    Aborted,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(
    not(verus_keep_ghost),
    derive(serde::Serialize, serde::Deserialize),
    serde(rename_all = "camelCase")
)]
#[cfg_attr(verus_keep_ghost, verus_verify)]
#[doc = "`pub enum Rule`"]
pub enum Rule {
    #[doc = "`Solo`"]
    Solo,
    #[doc = "`Second`"]
    Second,
    #[doc = "`Waived`"]
    Waived,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(verus_keep_ghost, verus_verify)]
#[cfg_attr(
    not(verus_keep_ghost),
    expect(
        clippy::struct_excessive_bools,
        reason = "each field is one independent fact the proof names"
    )
)]
pub(crate) struct Approver {
    pub(crate) proposed: bool,
    pub(crate) installed_here: bool,
    pub(crate) held_before: bool,
    pub(crate) current: bool,
    pub(crate) same_change: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(verus_keep_ghost, verus_verify)]
#[cfg_attr(
    not(verus_keep_ghost),
    expect(
        clippy::struct_excessive_bools,
        reason = "each field is one independent fact the proof names"
    )
)]
pub(crate) struct Evidence {
    pub(crate) same_change: bool,
    pub(crate) descends: bool,
    pub(crate) inputs_hold: bool,
    pub(crate) approved: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(verus_keep_ghost, verus_verify)]
pub(crate) enum Outcome {
    Install,
    Replay,
    FreshReview,
    Refused,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(verus_keep_ghost, verus_verify)]
pub(crate) enum Gate {
    Stay,
    Reopen,
    Finish,
}

#[cfg(verus_keep_ghost)]
verus! {
    pub(crate) closed spec fn independent(approver: Approver) -> bool {
        &&& !approver.proposed
        &&& !approver.installed_here
        &&& approver.held_before
        &&& approver.current
        &&& approver.same_change
    }

    pub(crate) closed spec fn alone(rule: Rule, holders: u64) -> bool {
        rule is Waived || (rule is Solo && holders <= 1)
    }

    pub(crate) closed spec fn approved_spec(
        proposed_under: Rule, now: Rule, holders: u64, approver: Option<Approver>,
    ) -> bool {
        if alone(proposed_under, holders) && alone(now, holders) {
            true
        } else {
            approver matches Some(who) && independent(who)
        }
    }

    pub(crate) closed spec fn outcome_spec(held: Decision, seen: Evidence) -> Outcome {
        match held {
            Decision::Committed => if seen.same_change { Outcome::Replay } else { Outcome::Refused },
            Decision::Aborted => Outcome::Refused,
            Decision::Pending => if !seen.same_change || !seen.descends {
                Outcome::Refused
            } else if !seen.inputs_hold {
                Outcome::FreshReview
            } else if seen.approved {
                Outcome::Install
            } else {
                Outcome::Refused
            },
        }
    }

    pub(crate) closed spec fn settled(held: Decision, seen: Option<Evidence>) -> Decision {
        match seen {
            Some(evidence) => if outcome_spec(held, evidence) is Install { Decision::Committed } else { held },
            None => if held is Pending { Decision::Aborted } else { held },
        }
    }

    pub(crate) closed spec fn after(held: Decision, events: Seq<Option<Evidence>>) -> Decision
        decreases events.len()
    {
        if events.len() == 0 { held } else { settled(after(held, events.drop_last()), events.last()) }
    }

    pub(crate) closed spec fn installs(held: Decision, events: Seq<Option<Evidence>>) -> nat
        decreases events.len()
    {
        if events.len() == 0 { 0 } else {
            let before = after(held, events.drop_last());
            installs(held, events.drop_last()) + match events.last() {
                Some(seen) if outcome_spec(before, seen) is Install => 1nat,
                _ => 0nat,
            }
        }
    }

    proof fn an_operation_installs_at_most_once(events: Seq<Option<Evidence>>)
        ensures
            installs(Decision::Pending, events) <= 1,
            installs(Decision::Pending, events) == 1 <==> after(Decision::Pending, events) is Committed,
        decreases events.len()
    {
        if events.len() > 0 { an_operation_installs_at_most_once(events.drop_last()); }
    }

    proof fn a_decision_is_final(held: Decision, events: Seq<Option<Evidence>>)
        requires !(held is Pending),
        ensures after(held, events) == held, installs(held, events) == 0,
        decreases events.len()
    {
        if events.len() > 0 { a_decision_is_final(held, events.drop_last()); }
    }

    proof fn a_changed_input_never_installs(held: Decision, seen: Evidence)
        requires !seen.inputs_hold || !seen.approved || !seen.same_change || !seen.descends,
        ensures !(outcome_spec(held, seen) is Install),
    {}

    proof fn nobody_approves_their_own_change(
        proposed_under: Rule, now: Rule, holders: u64, who: Approver,
    )
        requires
            who.proposed || who.installed_here,
            approved_spec(proposed_under, now, holders, Some(who)),
        ensures alone(proposed_under, holders), alone(now, holders),
    {}

    proof fn a_second_person_ends_solo(proposed_under: Rule, now: Rule, holders: u64)
        requires
            proposed_under is Second || now is Second
                || (holders > 1 && (proposed_under is Solo || now is Solo)),
        ensures !approved_spec(proposed_under, now, holders, None),
    {}

    proof fn both_ways_to_promote_exist(who: Approver)
        requires independent(who),
        ensures
            approved_spec(Rule::Solo, Rule::Solo, 1, None),
            approved_spec(Rule::Waived, Rule::Waived, 2, None),
            approved_spec(Rule::Second, Rule::Second, 2, Some(who)),
            outcome_spec(Decision::Pending, Evidence {
                same_change: true, descends: true, inputs_hold: true, approved: true,
            }) is Install,
    {}

    pub(crate) closed spec fn gate_spec(same_operation: bool, decision: Option<Decision>) -> Gate {
        if !same_operation { Gate::Stay } else {
            match decision {
                Some(Decision::Committed) => Gate::Finish,
                Some(Decision::Aborted) => Gate::Reopen,
                Some(Decision::Pending) | None => Gate::Stay,
            }
        }
    }

    pub(crate) closed spec fn may_follow_spec(held: Option<Decision>, next: Decision) -> bool {
        match held {
            Some(Decision::Committed) => next is Committed,
            Some(Decision::Aborted) => next is Aborted,
            Some(Decision::Pending) | None => true,
        }
    }

    proof fn a_kept_decision_is_final(held: Decision, next: Decision)
        requires may_follow_spec(Some(held), next), !(held is Pending),
        ensures next == held,
    {}

    proof fn silence_never_opens_a_frozen_fork(same_operation: bool)
        ensures
            gate_spec(same_operation, None) is Stay,
            gate_spec(same_operation, Some(Decision::Pending)) is Stay,
            gate_spec(false, Some(Decision::Aborted)) is Stay,
    {}
}

#[must_use]
#[cfg_attr(verus_keep_ghost, verus_spec(r => ensures r == alone(rule, holders)))]
pub(crate) const fn one_is_enough(rule: Rule, holders: u64) -> bool {
    match rule {
        Rule::Waived => true,
        Rule::Solo => holders <= 1,
        Rule::Second => false,
    }
}

#[must_use]
#[cfg_attr(verus_keep_ghost, verus_spec(r => ensures
    r == approved_spec(proposed_under, now, holders, approver)
))]
pub(crate) const fn approved(
    proposed_under: Rule,
    now: Rule,
    holders: u64,
    approver: Option<Approver>,
) -> bool {
    if one_is_enough(proposed_under, holders) && one_is_enough(now, holders) {
        return true;
    }
    match approver {
        Some(who) => {
            !who.proposed
                && !who.installed_here
                && who.held_before
                && who.current
                && who.same_change
        }
        None => false,
    }
}

#[must_use]
#[cfg_attr(verus_keep_ghost, verus_spec(r => ensures r == outcome_spec(held, seen)))]
pub(crate) const fn outcome(held: Decision, seen: Evidence) -> Outcome {
    match held {
        Decision::Committed if seen.same_change => Outcome::Replay,
        Decision::Pending if seen.same_change && seen.descends => {
            if !seen.inputs_hold {
                Outcome::FreshReview
            } else if seen.approved {
                Outcome::Install
            } else {
                Outcome::Refused
            }
        }
        Decision::Pending | Decision::Committed | Decision::Aborted => Outcome::Refused,
    }
}

#[must_use]
#[cfg_attr(verus_keep_ghost, verus_spec(r => ensures r == may_follow_spec(held, next)))]
pub(crate) const fn may_follow(held: Option<Decision>, next: Decision) -> bool {
    match held {
        Some(Decision::Committed) => matches!(next, Decision::Committed),
        Some(Decision::Aborted) => matches!(next, Decision::Aborted),
        Some(Decision::Pending) | None => true,
    }
}

#[must_use]
#[cfg_attr(verus_keep_ghost, verus_spec(r => ensures r == gate_spec(same_operation, decision)))]
pub(crate) const fn gate(same_operation: bool, decision: Option<Decision>) -> Gate {
    match decision {
        Some(Decision::Committed) if same_operation => Gate::Finish,
        Some(Decision::Aborted) if same_operation => Gate::Reopen,
        Some(Decision::Committed | Decision::Aborted | Decision::Pending) | None => Gate::Stay,
    }
}
