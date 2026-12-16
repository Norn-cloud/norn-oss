#![deny(clippy::default_numeric_fallback)]

#[cfg(verus_keep_ghost)]
use vstd::prelude::*;

pub(crate) struct CallIdentity<A, O, I, B> {
    pub(crate) action: A,
    pub(crate) object: O,
    pub(crate) input: I,
    pub(crate) actor: A,
    pub(crate) rule_binding: B,
}

pub(crate) fn same_call<A: PartialEq, O: PartialEq, I: PartialEq, B: PartialEq>(
    recorded: &CallIdentity<A, O, I, B>,
    call: &CallIdentity<A, O, I, B>,
) -> bool {
    recorded.action == call.action
        && recorded.object == call.object
        && recorded.input == call.input
        && recorded.actor == call.actor
        && recorded.rule_binding == call.rule_binding
}

pub(crate) trait RecordedCall {
    fn same_call(&self, call: &Self) -> bool;
}

#[cfg_attr(verus_keep_ghost, verus_verify)]
pub(crate) enum ReplaySlot {
    Empty,
    Present,
    Unreadable,
}

#[cfg(verus_keep_ghost)]
verus! {
    spec fn replay_slot_occupied_scalar(version: u64, has_values: bool) -> bool {
        version != 0 || has_values
    }

    spec fn replay_slot_matches(version: u64, has_values: bool, slot: ReplaySlot) -> bool {
        (slot == ReplaySlot::Empty <==> (version == 0 && !has_values))
            && (slot == ReplaySlot::Present <==> (version != 0 && has_values))
            && (slot == ReplaySlot::Unreadable <==> (version != 0 && !has_values
                || version == 0 && has_values))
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

pub(crate) fn decide_replay<R: RecordedCall>(recorded: Recorded<R>, call: &R) -> ReplayDecision<R> {
    let same = matches!(&recorded, Recorded::Record(record) if record.same_call(call));
    disposition(recorded, same)
}

#[cfg(verus_keep_ghost)]
verus! {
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
