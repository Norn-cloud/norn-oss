#![doc = " Pure per-key claim decisions for the v2 action commit: the version a"]
#![doc = " consume, produce or pin fences through the commit's CAS, the state it"]
#![doc = " leaves, and whether two bindings of one key may share a commit."]
#![doc = ""]
#![doc = " Verus proves: a consumed or tombstoned key never becomes live again, a key"]
#![doc = " bound twice is refused unless both bindings only pin it (so no key is"]
#![doc = " consumed twice and consume and pin never share a key), and produce admits"]
#![doc = " only an absent, never-written key at expected version 0."]
#![deny(clippy::default_numeric_fallback)]

#[cfg(verus_keep_ghost)]
use vstd::prelude::*;

#[doc = " The durable state of one key as the commit's snapshot read it."]
#[cfg_attr(not(verus_keep_ghost), derive(Debug, PartialEq, Eq))]
#[derive(Clone, Copy)]
#[cfg_attr(verus_keep_ghost, verus_verify)]
pub(crate) enum KeyState {
    #[doc = " No row at this key; a nonzero version is a retained tombstone."]
    Absent,
    Live,
    Pinned,
    #[doc = " Ended: the row is in a terminal lifecycle state."]
    Consumed,
}

#[doc = " How one commit uses one key."]
#[cfg_attr(not(verus_keep_ghost), derive(Debug, PartialEq, Eq))]
#[derive(Clone, Copy)]
#[cfg_attr(verus_keep_ghost, verus_verify)]
pub(crate) enum KeyMode {
    Consume,
    Produce,
    Pin,
}

#[doc = " Why one key's use is refused."]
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

    #[doc = " The state of one key after a sequence of commits, each with the version it read."]
    spec fn run(state: KeyState, ops: Seq<(KeyMode, u64)>) -> KeyState
        decreases ops.len(),
    {
        if ops.len() == 0 { state } else { run(step(ops[0].0, state, ops[0].1), ops.drop_first()) }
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

    #[doc = " (a) `Consumed` is absorbing: no later commit makes the key live again."]
    #[verifier::verify]
    proof fn consumed_is_absorbing(ops: Seq<(KeyMode, u64)>)
        ensures run(KeyState::Consumed, ops) == KeyState::Consumed,
        decreases ops.len(),
    {
        if ops.len() > 0 {
            consumed_is_absorbing(ops.drop_first());
        }
    }

    #[doc = " A retained tombstone is never resurrected by a produce."]
    #[verifier::verify]
    proof fn tombstone_never_produced(version: u64)
        requires version != 0,
        ensures step(KeyMode::Produce, KeyState::Absent, version) == KeyState::Absent,
    {}

    #[doc = " (b) + (c) A key bound twice in one commit is admitted only as two pins."]
    #[verifier::verify]
    proof fn alias_admits_only_pins(first: KeyMode, second: KeyMode)
        ensures
            expected_alias(first, second) is None ==> first == KeyMode::Pin && second == KeyMode::Pin,
            expected_alias(KeyMode::Consume, KeyMode::Consume) is Some,
            expected_alias(KeyMode::Consume, KeyMode::Pin) is Some,
            expected_alias(KeyMode::Pin, KeyMode::Consume) is Some,
    {}

    #[doc = " (d) Produce admits only an absent, never-written key, fencing version 0."]
    #[verifier::verify]
    proof fn produce_admits_only_absent(state: KeyState, version: u64)
        requires expected_decide(KeyMode::Produce, state, version) is Ok,
        ensures
            state == KeyState::Absent,
            version == 0,
            expected_decide(KeyMode::Produce, state, version) matches Ok(e) && e == 0,
    {}

    #[doc = " Consume and pin fence exactly the nonzero version they read, of a live key."]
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

#[doc = " Decide one key's use against its read state and version: `Ok` carries the"]
#[doc = " version the commit's CAS must still observe."]
#[cfg_attr(verus_keep_ghost, verus_spec(r => ensures
    r == expected_decide(mode, state, version),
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

#[doc = " Whether a key already bound as `first` may also be bound as `second` in the"]
#[doc = " same commit: only two pins merge."]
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
