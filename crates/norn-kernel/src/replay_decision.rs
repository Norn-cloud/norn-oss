#![deny(clippy::default_numeric_fallback)]

#[cfg(verus_keep_ghost)]
use vstd::prelude::*;

#[cfg_attr(not(verus_keep_ghost), derive(Debug, PartialEq, Eq))]
#[derive(Clone, Copy)]
#[cfg_attr(verus_keep_ghost, verus_verify)]
pub(crate) struct TraceIdentity<'a> {
    pub(crate) trace_id: &'a str,
    pub(crate) intent_ref: Option<&'a str>,
    pub(crate) session_digest: Option<&'a str>,
}

#[cfg_attr(not(verus_keep_ghost), derive(Debug, PartialEq, Eq))]
#[derive(Clone, Copy)]
#[cfg_attr(verus_keep_ghost, verus_verify)]
pub(crate) struct CallIdentity<'a> {
    pub(crate) action: &'a str,
    pub(crate) object_type: &'a str,
    pub(crate) object_key: &'a str,
    pub(crate) actor: &'a str,
    pub(crate) rule_binding: Option<&'a str>,
    pub(crate) trace: Option<TraceIdentity<'a>>,
    pub(crate) claim_binding: Option<&'a str>,
}

#[cfg_attr(not(verus_keep_ghost), derive(Debug, PartialEq, Eq))]
#[derive(Clone, Copy)]
#[cfg_attr(verus_keep_ghost, verus_verify)]
pub(crate) struct GeneratedCall<'a> {
    pub(crate) effect_kind: Option<&'a str>,
    pub(crate) action: &'a str,
    pub(crate) object_type: &'a str,
    pub(crate) object_key: &'a str,
    pub(crate) actor: &'a str,
    pub(crate) trace: Option<TraceIdentity<'a>>,
}

#[cfg_attr(not(verus_keep_ghost), derive(Debug, PartialEq, Eq))]
#[derive(Clone, Copy)]
#[cfg_attr(verus_keep_ghost, verus_verify)]
pub(crate) struct GeneratedTarget<'a> {
    pub(crate) action: &'a str,
    pub(crate) trigger_type: &'a str,
    pub(crate) fixed_trigger: Option<(&'a str, &'a str)>,
    pub(crate) actor: &'a str,
    pub(crate) trace: Option<TraceIdentity<'a>>,
}

#[cfg_attr(verus_keep_ghost, verus_verify)]
pub(crate) enum ReplaySlot {
    Empty,
    Present,
    Unreadable,
}

#[cfg_attr(verus_keep_ghost, verus_verify)]
pub(crate) enum Recorded<R> {
    Empty,
    Unreadable,
    Record(R),
}

#[cfg_attr(verus_keep_ghost, verus_verify)]
pub(crate) enum ReplayDecision<R> {
    Fresh,
    Replay(R),
    Conflict,
}

#[cfg(verus_keep_ghost)]
verus! {
    spec fn optional_text_eq(left: Option<&str>, right: Option<&str>) -> bool {
        match left {
            Some(a) => match right {
                Some(b) => a@ == b@,
                None => false,
            },
            None => right.is_none(),
        }
    }

    spec fn trace_fields_eq(left: TraceIdentity, right: TraceIdentity) -> bool {
        left.trace_id@ == right.trace_id@
            && optional_text_eq(left.intent_ref, right.intent_ref)
            && optional_text_eq(left.session_digest, right.session_digest)
    }

    spec fn trace_eq<'a, 'b>(
        left: Option<TraceIdentity<'a>>,
        right: Option<TraceIdentity<'b>>,
    ) -> bool {
        match left {
            Some(a) => match right {
                Some(b) => trace_fields_eq(a, b),
                None => false,
            },
            None => right.is_none(),
        }
    }

    spec fn same_call_spec(
        recorded: CallIdentity,
        call: CallIdentity,
        same_input: bool,
    ) -> bool {
        recorded.action@ == call.action@
            && recorded.object_type@ == call.object_type@
            && recorded.object_key@ == call.object_key@
            && recorded.actor@ == call.actor@
            && optional_text_eq(recorded.rule_binding, call.rule_binding)
            && trace_eq(recorded.trace, call.trace)
            && optional_text_eq(recorded.claim_binding, call.claim_binding)
            && same_input
    }

    spec fn with_claim<'a>(
        call: CallIdentity<'a>,
        claim_binding: Option<&'a str>,
    ) -> CallIdentity<'a> {
        CallIdentity { claim_binding, ..call }
    }

    spec fn repeats_spec(
        recorded: CallIdentity,
        call: CallIdentity,
        earlier: Option<&str>,
        same_input: bool,
    ) -> bool {
        same_call_spec(recorded, call, same_input)
            || (earlier.is_some()
                && same_call_spec(recorded, with_claim(call, earlier), same_input))
    }

    spec fn fixed_trigger_matches(
        recorded: GeneratedCall,
        fixed: Option<(&str, &str)>,
    ) -> bool {
        match fixed {
            None => true,
            Some((object_type, object_key)) => {
                recorded.object_type@ == object_type@
                    && recorded.object_key@ == object_key@
            }
        }
    }

    spec fn same_generated_call_spec(
        recorded: GeneratedCall,
        target: GeneratedTarget,
        same_input: bool,
    ) -> bool {
        optional_text_eq(recorded.effect_kind, Some("v2"))
            && recorded.action@ == target.action@
            && recorded.object_type@ == target.trigger_type@
            && fixed_trigger_matches(recorded, target.fixed_trigger)
            && recorded.actor@ == target.actor@
            && trace_eq(recorded.trace, target.trace)
            && same_input
    }

    spec fn replay_slot_occupied_scalar(version: u64, has_values: bool) -> bool {
        version != 0 || has_values
    }

    spec fn replay_slot_matches(version: u64, has_values: bool, slot: ReplaySlot) -> bool {
        (slot == ReplaySlot::Empty <==> (version == 0 && !has_values))
            && (slot == ReplaySlot::Present <==> (version != 0 && has_values))
            && (slot == ReplaySlot::Unreadable <==> (version != 0 && !has_values
                || version == 0 && has_values))
    }

    spec fn replay_result<R>(slot: Recorded<R>, same: bool, result: ReplayDecision<R>) -> bool {
        match slot {
            Recorded::Empty => result == ReplayDecision::Fresh,
            Recorded::Unreadable => result == ReplayDecision::Conflict,
            Recorded::Record(record) => if same {
                result == ReplayDecision::Replay(record)
            } else {
                result == ReplayDecision::Conflict
            },
        }
    }

    spec fn replay_decision_spec<'a, 'b, R>(
        slot: Recorded<(R, CallIdentity<'a>, bool)>,
        call: CallIdentity<'b>,
        earlier: Option<&str>,
        result: ReplayDecision<R>,
    ) -> bool {
        match slot {
            Recorded::Empty => result == ReplayDecision::Fresh,
            Recorded::Unreadable => result == ReplayDecision::Conflict,
            Recorded::Record((record, identity, same_input)) => {
                if repeats_spec(identity, call, earlier, same_input) {
                    result == ReplayDecision::Replay(record)
                } else {
                    result == ReplayDecision::Conflict
                }
            }
        }
    }

    spec fn generated_replay_decision_spec<'a, 'b, R>(
        slot: Recorded<(R, GeneratedCall<'a>, bool)>,
        target: GeneratedTarget<'b>,
        result: ReplayDecision<R>,
    ) -> bool {
        match slot {
            Recorded::Empty => result == ReplayDecision::Fresh,
            Recorded::Unreadable => result == ReplayDecision::Conflict,
            Recorded::Record((record, identity, same_input)) => {
                if same_generated_call_spec(identity, target, same_input) {
                    result == ReplayDecision::Replay(record)
                } else {
                    result == ReplayDecision::Conflict
                }
            }
        }
    }

    #[verifier::verify]
    proof fn deleted_replay_slot_is_unreadable(version: u64, slot: ReplaySlot)
        requires version > 0, replay_slot_matches(version, false, slot),
        ensures slot == ReplaySlot::Unreadable, slot != ReplaySlot::Empty, slot != ReplaySlot::Present,
    {}

    #[verifier::verify]
    proof fn zero_version_with_values_is_unreadable(slot: ReplaySlot)
        requires replay_slot_matches(0, true, slot),
        ensures slot == ReplaySlot::Unreadable,
    {}

    #[verifier::verify]
    proof fn empty_replay_slot_is_unoccupied(version: u64, has_values: bool, slot: ReplaySlot)
        requires replay_slot_matches(version, has_values, slot),
        ensures slot == ReplaySlot::Empty <==> !replay_slot_occupied_scalar(version, has_values),
    {}

    #[verifier::verify]
    proof fn fresh_iff_vacant<R>(slot: Recorded<R>, same: bool)
        ensures replay_result(slot, same, ReplayDecision::Fresh) <==> slot == Recorded::Empty,
    {
        match slot {
            Recorded::Empty => {},
            Recorded::Record(_) => {},
            Recorded::Unreadable => {},
        }
    }

    proof fn replay_binds_same_identity<'a, 'b, R>(
        record: R,
        identity: CallIdentity<'a>,
        call: CallIdentity<'b>,
        earlier: Option<&str>,
        same_input: bool,
        result: ReplayDecision<R>,
    )
        requires
            replay_decision_spec(
                Recorded::Record((record, identity, same_input)),
                call,
                earlier,
                result,
            ),
        ensures
            (result == ReplayDecision::Replay(record))
                <==> repeats_spec(identity, call, earlier, same_input),
            (result == ReplayDecision::Conflict)
                <==> !repeats_spec(identity, call, earlier, same_input),
            earlier.is_none() ==> ((result == ReplayDecision::Replay(record))
                <==> same_call_spec(identity, call, same_input)),
    {}

    proof fn an_earlier_claim_changes_nothing_else<'a, 'b>(
        recorded: CallIdentity<'a>,
        call: CallIdentity<'b>,
        earlier: Option<&str>,
        same_input: bool,
    )
        requires repeats_spec(recorded, call, earlier, same_input),
        ensures
            same_input,
            same_call_spec(with_claim(recorded, None), with_claim(call, None), same_input),
            optional_text_eq(recorded.claim_binding, call.claim_binding)
                || (earlier.is_some() && optional_text_eq(recorded.claim_binding, earlier)),
    {}

    proof fn generated_replay_requires_v2_and_same_identity<'a, 'b, R>(
        record: R,
        identity: GeneratedCall<'a>,
        target: GeneratedTarget<'b>,
        same_input: bool,
        result: ReplayDecision<R>,
    )
        requires
            generated_replay_decision_spec(
                Recorded::Record((record, identity, same_input)),
                target,
                result,
            ),
        ensures
            (result == ReplayDecision::Replay(record))
                <==> same_generated_call_spec(identity, target, same_input),
            (result == ReplayDecision::Replay(record))
                ==> optional_text_eq(identity.effect_kind, Some("v2")),
            (result == ReplayDecision::Conflict)
                <==> !same_generated_call_spec(identity, target, same_input),
    {}
}

#[cfg_attr(verus_keep_ghost, verus_spec(result => ensures
    result == optional_text_eq(left, right),
))]
fn same_optional_text(left: Option<&str>, right: Option<&str>) -> bool {
    match (left, right) {
        (Some(a), Some(b)) => a == b,
        (None, None) => true,
        (Some(_), None) | (None, Some(_)) => false,
    }
}

#[cfg_attr(verus_keep_ghost, verus_spec(result => ensures
    result == trace_eq(left, right),
))]
fn same_trace(left: Option<TraceIdentity<'_>>, right: Option<TraceIdentity<'_>>) -> bool {
    match (left, right) {
        (Some(a), Some(b)) => {
            a.trace_id == b.trace_id
                && same_optional_text(a.intent_ref, b.intent_ref)
                && same_optional_text(a.session_digest, b.session_digest)
        }
        (None, None) => true,
        (Some(_), None) | (None, Some(_)) => false,
    }
}

#[cfg_attr(verus_keep_ghost, verus_spec(result => ensures
    result == same_call_spec(*recorded, *call, same_input),
))]
pub(crate) fn same_call(
    recorded: &CallIdentity<'_>,
    call: &CallIdentity<'_>,
    same_input: bool,
) -> bool {
    recorded.action == call.action
        && recorded.object_type == call.object_type
        && recorded.object_key == call.object_key
        && recorded.actor == call.actor
        && same_optional_text(recorded.rule_binding, call.rule_binding)
        && same_trace(recorded.trace, call.trace)
        && same_optional_text(recorded.claim_binding, call.claim_binding)
        && same_input
}

#[cfg_attr(verus_keep_ghost, verus_spec(result => ensures
    result == repeats_spec(*recorded, *call, earlier, same_input),
))]
fn repeats(
    recorded: &CallIdentity<'_>,
    call: &CallIdentity<'_>,
    earlier: Option<&str>,
    same_input: bool,
) -> bool {
    if same_call(recorded, call, same_input) {
        return true;
    }
    if earlier.is_none() {
        return false;
    }
    let before = CallIdentity {
        action: call.action,
        object_type: call.object_type,
        object_key: call.object_key,
        actor: call.actor,
        rule_binding: call.rule_binding,
        trace: call.trace,
        claim_binding: earlier,
    };
    same_call(recorded, &before, same_input)
}

#[cfg_attr(verus_keep_ghost, verus_spec(result => ensures
    result == same_generated_call_spec(*recorded, *target, same_input),
))]
pub(crate) fn same_generated_call(
    recorded: &GeneratedCall<'_>,
    target: &GeneratedTarget<'_>,
    same_input: bool,
) -> bool {
    let fixed_matches = match target.fixed_trigger {
        None => true,
        Some((object_type, object_key)) => {
            recorded.object_type == object_type && recorded.object_key == object_key
        }
    };
    same_optional_text(recorded.effect_kind, Some("v2"))
        && recorded.action == target.action
        && recorded.object_type == target.trigger_type
        && fixed_matches
        && recorded.actor == target.actor
        && same_trace(recorded.trace, target.trace)
        && same_input
}

#[cfg_attr(verus_keep_ghost, verus_spec(r => ensures
    replay_slot_matches(version, has_values, r),
))]
pub(crate) const fn classify_replay_slot(version: u64, has_values: bool) -> ReplaySlot {
    match (version, has_values) {
        (0, false) => ReplaySlot::Empty,
        (0, true) | (_, false) => ReplaySlot::Unreadable,
        (_, true) => ReplaySlot::Present,
    }
}

#[cfg_attr(verus_keep_ghost, verus_spec(r => ensures
    replay_result(recorded, same, r),
))]
fn disposition<R>(recorded: Recorded<R>, same: bool) -> ReplayDecision<R> {
    match recorded {
        Recorded::Empty => ReplayDecision::Fresh,
        Recorded::Record(record) if same => ReplayDecision::Replay(record),
        Recorded::Record(_) | Recorded::Unreadable => ReplayDecision::Conflict,
    }
}

#[cfg_attr(verus_keep_ghost, verus_spec(r => ensures
    replay_decision_spec(recorded, *call, earlier, r),
))]
pub(crate) fn decide_replay<R>(
    recorded: Recorded<(R, CallIdentity<'_>, bool)>,
    call: &CallIdentity<'_>,
    earlier: Option<&str>,
) -> ReplayDecision<R> {
    match recorded {
        Recorded::Empty => disposition(Recorded::Empty, false),
        Recorded::Unreadable => disposition(Recorded::Unreadable, false),
        Recorded::Record((record, identity, same_input)) => {
            let same = repeats(&identity, call, earlier, same_input);
            disposition(Recorded::Record(record), same)
        }
    }
}

#[cfg_attr(verus_keep_ghost, verus_spec(r => ensures
    generated_replay_decision_spec(recorded, *target, r),
))]
pub(crate) fn decide_generated_replay<R>(
    recorded: Recorded<(R, GeneratedCall<'_>, bool)>,
    target: &GeneratedTarget<'_>,
) -> ReplayDecision<R> {
    match recorded {
        Recorded::Empty => disposition(Recorded::Empty, false),
        Recorded::Unreadable => disposition(Recorded::Unreadable, false),
        Recorded::Record((record, identity, same_input)) => {
            let same = same_generated_call(&identity, target, same_input);
            disposition(Recorded::Record(record), same)
        }
    }
}
