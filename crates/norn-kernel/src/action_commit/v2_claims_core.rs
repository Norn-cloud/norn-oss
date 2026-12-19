#![deny(clippy::default_numeric_fallback)]

#[cfg(verus_keep_ghost)]
use vstd::prelude::*;

#[cfg_attr(not(verus_keep_ghost), derive(Debug, PartialEq, Eq))]
#[derive(Clone, Copy)]
#[cfg_attr(verus_keep_ghost, verus_verify)]
pub(crate) enum KeyState {
    Absent,
    Live,
    Pinned,
    Consumed,
}

#[cfg_attr(not(verus_keep_ghost), derive(Debug, PartialEq, Eq))]
#[derive(Clone, Copy)]
#[cfg_attr(verus_keep_ghost, verus_verify)]
pub(crate) enum KeyMode {
    Consume,
    Produce,
    Pin,
}

#[cfg_attr(not(verus_keep_ghost), derive(Debug, PartialEq, Eq))]
#[derive(Clone, Copy)]
#[cfg_attr(verus_keep_ghost, verus_verify)]
pub(crate) enum KeyRefusal {
    AlreadyConsumed,
    Missing,
    AlreadyProduced,
    PinnedElsewhere,
}

#[cfg(verus_keep_ghost)]
verus! {
    spec fn expected_decide(mode: KeyMode, state: KeyState, version: u64) -> Result<u64, KeyRefusal> {
        match (mode, state) {
            (KeyMode::Consume | KeyMode::Produce | KeyMode::Pin, KeyState::Consumed) => {
                Err(KeyRefusal::AlreadyConsumed)
            }
            (KeyMode::Produce, KeyState::Absent) => {
                if version == 0 { Ok(0) } else { Err(KeyRefusal::AlreadyConsumed) }
            }
            (KeyMode::Produce, KeyState::Live | KeyState::Pinned) => Err(KeyRefusal::AlreadyProduced),
            (KeyMode::Consume | KeyMode::Pin, KeyState::Absent) => {
                if version == 0 { Err(KeyRefusal::Missing) } else { Err(KeyRefusal::AlreadyConsumed) }
            }
            (KeyMode::Consume, KeyState::Pinned) => {
                if version == 0 { Err(KeyRefusal::Missing) } else { Err(KeyRefusal::PinnedElsewhere) }
            }
            (KeyMode::Consume | KeyMode::Pin, KeyState::Live) | (KeyMode::Pin, KeyState::Pinned) => {
                if version == 0 { Err(KeyRefusal::Missing) } else { Ok(version) }
            }
        }
    }

    spec fn expected_after(mode: KeyMode, state: KeyState) -> KeyState {
        match mode {
            KeyMode::Consume => KeyState::Consumed,
            KeyMode::Produce => KeyState::Live,
            KeyMode::Pin => state,
        }
    }

    spec fn step(mode: KeyMode, state: KeyState, version: u64) -> KeyState {
        match expected_decide(mode, state, version) {
            Ok(_) => expected_after(mode, state),
            Err(_) => state,
        }
    }

    spec fn run(state: KeyState, ops: Seq<(KeyMode, u64)>) -> KeyState
        decreases ops.len(),
    {
        if ops.len() == 0 { state } else { run(step(ops[0].0, state, ops[0].1), ops.drop_first()) }
    }

    spec fn successful_consumes(state: KeyState, ops: Seq<(KeyMode, u64)>) -> nat
        decreases ops.len(),
    {
        if ops.len() == 0 {
            0
        } else {
            let mode = ops[0].0;
            let version = ops[0].1;
            let this = if mode == KeyMode::Consume && expected_decide(mode, state, version) is Ok { 1nat } else { 0nat };
            this + successful_consumes(step(mode, state, version), ops.drop_first())
        }
    }

    #[verifier::verify]
    proof fn consumed_claim_has_no_future_successful_spend(ops: Seq<(KeyMode, u64)>)
        ensures successful_consumes(KeyState::Consumed, ops) == 0,
        decreases ops.len(),
    {
        if ops.len() > 0 {
            let mode = ops[0].0;
            let version = ops[0].1;
            assert(expected_decide(mode, KeyState::Consumed, version) is Err);
            assert(step(mode, KeyState::Consumed, version) == KeyState::Consumed);
            consumed_claim_has_no_future_successful_spend(ops.drop_first());
        }
    }

    #[verifier::verify]
    proof fn history_consumes_at_most_once(state: KeyState, ops: Seq<(KeyMode, u64)>)
        ensures successful_consumes(state, ops) <= 1,
        decreases ops.len(),
    {
        if ops.len() > 0 {
            let mode = ops[0].0;
            let version = ops[0].1;
            let next = step(mode, state, version);
            let this = if mode == KeyMode::Consume && expected_decide(mode, state, version) is Ok { 1nat } else { 0nat };
            assert(successful_consumes(state, ops) == this + successful_consumes(next, ops.drop_first()));
            if this == 1 {
                assert(next == KeyState::Consumed);
                consumed_claim_has_no_future_successful_spend(ops.drop_first());
            } else {
                history_consumes_at_most_once(next, ops.drop_first());
            }
        }
    }

    spec fn expected_alias(first: KeyMode, second: KeyMode) -> Option<KeyRefusal> {
        match (first, second) {
            (KeyMode::Pin, KeyMode::Pin) => None,
            (KeyMode::Consume, KeyMode::Consume) => Some(KeyRefusal::AlreadyConsumed),
            (KeyMode::Consume, KeyMode::Pin) | (KeyMode::Pin, KeyMode::Consume) => {
                Some(KeyRefusal::PinnedElsewhere)
            }
            _ => Some(KeyRefusal::AlreadyProduced),
        }
    }

    #[verifier::verify]
    proof fn consumed_is_absorbing(ops: Seq<(KeyMode, u64)>)
        ensures run(KeyState::Consumed, ops) == KeyState::Consumed,
        decreases ops.len(),
    {
        if ops.len() > 0 {
            consumed_is_absorbing(ops.drop_first());
        }
    }

    #[verifier::verify]
    proof fn tombstone_never_produced(version: u64)
        requires version != 0,
        ensures step(KeyMode::Produce, KeyState::Absent, version) == KeyState::Absent,
    {}

    #[verifier::verify]
    proof fn alias_admits_only_pins(first: KeyMode, second: KeyMode)
        ensures
            expected_alias(first, second) is None ==> first == KeyMode::Pin && second == KeyMode::Pin,
            expected_alias(KeyMode::Consume, KeyMode::Consume) is Some,
            expected_alias(KeyMode::Consume, KeyMode::Pin) is Some,
            expected_alias(KeyMode::Pin, KeyMode::Consume) is Some,
    {}

    #[verifier::verify]
    proof fn produce_admits_only_absent(state: KeyState, version: u64)
        requires expected_decide(KeyMode::Produce, state, version) is Ok,
        ensures
            state == KeyState::Absent,
            version == 0,
            expected_decide(KeyMode::Produce, state, version) matches Ok(e) && e == 0,
    {}

    #[verifier::verify]
    proof fn spend_fences_read_version(mode: KeyMode, state: KeyState, version: u64)
        requires
            mode != KeyMode::Produce,
            expected_decide(mode, state, version) is Ok,
        ensures
            expected_decide(mode, state, version) matches Ok(e) && e == version,
            version != 0,
            state == KeyState::Live || (mode == KeyMode::Pin && state == KeyState::Pinned),
    {}
}

#[cfg_attr(verus_keep_ghost, verus_spec(r => ensures
    r == expected_decide(mode, state, version),
    state == KeyState::Consumed ==> r is Err,
    r matches Ok(expected) && mode == KeyMode::Produce ==> state == KeyState::Absent
        && version == 0 && expected == 0,
    r matches Ok(expected) && mode != KeyMode::Produce ==> version != 0 && expected == version,
))]
pub(crate) const fn decide(
    mode: KeyMode,
    state: KeyState,
    version: u64,
) -> Result<u64, KeyRefusal> {
    match (mode, state) {
        (KeyMode::Consume | KeyMode::Produce | KeyMode::Pin, KeyState::Consumed) => {
            Err(KeyRefusal::AlreadyConsumed)
        }
        (KeyMode::Produce, KeyState::Absent) => {
            if version == 0 {
                Ok(0)
            } else {
                Err(KeyRefusal::AlreadyConsumed)
            }
        }
        (KeyMode::Produce, KeyState::Live | KeyState::Pinned) => Err(KeyRefusal::AlreadyProduced),
        (KeyMode::Consume | KeyMode::Pin, KeyState::Absent) => {
            if version == 0 {
                Err(KeyRefusal::Missing)
            } else {
                Err(KeyRefusal::AlreadyConsumed)
            }
        }
        (KeyMode::Consume, KeyState::Pinned) => {
            if version == 0 {
                Err(KeyRefusal::Missing)
            } else {
                Err(KeyRefusal::PinnedElsewhere)
            }
        }
        (KeyMode::Consume | KeyMode::Pin, KeyState::Live) | (KeyMode::Pin, KeyState::Pinned) => {
            if version == 0 {
                Err(KeyRefusal::Missing)
            } else {
                Ok(version)
            }
        }
    }
}

#[cfg_attr(verus_keep_ghost, verus_spec(r => ensures
    r == expected_alias(first, second),
    r is None ==> first == KeyMode::Pin && second == KeyMode::Pin,
))]
pub(crate) const fn alias(first: KeyMode, second: KeyMode) -> Option<KeyRefusal> {
    match (first, second) {
        (KeyMode::Pin, KeyMode::Pin) => None,
        (KeyMode::Consume, KeyMode::Consume) => Some(KeyRefusal::AlreadyConsumed),
        (KeyMode::Consume, KeyMode::Pin) | (KeyMode::Pin, KeyMode::Consume) => {
            Some(KeyRefusal::PinnedElsewhere)
        }
        (KeyMode::Produce, _) | (_, KeyMode::Produce) => Some(KeyRefusal::AlreadyProduced),
    }
}
