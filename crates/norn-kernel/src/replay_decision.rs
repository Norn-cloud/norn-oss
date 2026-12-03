//! K6 idempotency replay decision, the pure core of `action_commit::replay`.
//!
//! This file compiles standalone (core only): Charon extracts it with
//! `--start-from` and `verification/kernel-proof-v1/Binding` proves it. Record
//! decoding and the callers' early return stay glue in `action_commit`.

#![deny(clippy::default_numeric_fallback)]

#[cfg(verus_keep_ghost)]
use vstd::prelude::*;

/// The identity of a call that an idempotency key binds: the action, the
/// target object, the call's input, the actor, and the writer-closure binding.
pub(crate) struct CallIdentity<A, O, I, B> {
    /// The action.
    pub(crate) action: A,
    /// The target object.
    pub(crate) object: O,
    /// The call's input, as supplied (not the derived effective input).
    pub(crate) input: I,
    /// The actor.
    pub(crate) actor: A,
    /// TXN-RULE-1 writer-closure binding, if any.
    pub(crate) rule_binding: B,
}

/// Whether a recorded call and a new call are the same call: every
/// component of their identity is equal. Any other difference, including a
/// different input, is a different call.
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

/// A call record that can say whether it binds the same call as another.
pub(crate) trait RecordedCall {
    /// Whether `self`, as recorded, binds the same call as `call`.
    fn same_call(&self, call: &Self) -> bool;
}

/// Whether an idempotency slot can be used or decoded.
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

/// Version zero is reserved for keys that were never written.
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

/// What an idempotency key holds.
pub(crate) enum Recorded<R> {
    /// Nothing was committed under the key.
    Empty,
    /// A deleted or invalid record.
    Unreadable,
    /// The committed call's record.
    Record(R),
}

/// What a repeated idempotency key decides.
pub(crate) enum ReplayDecision<R> {
    /// Nothing was committed under the key: run the call.
    Fresh,
    /// The same call was committed: return its recorded outcome, commit nothing.
    Replay(R),
    /// The key was used for another call, or its record is unreadable.
    Conflict,
}

/// Decide a call against what its idempotency key holds.
pub(crate) fn decide_replay<R: RecordedCall>(recorded: Recorded<R>, call: &R) -> ReplayDecision<R> {
    match recorded {
        Recorded::Empty => ReplayDecision::Fresh,
        Recorded::Record(record) => {
            if record.same_call(call) {
                ReplayDecision::Replay(record)
            } else {
                ReplayDecision::Conflict
            }
        }
        Recorded::Unreadable => ReplayDecision::Conflict,
    }
}
