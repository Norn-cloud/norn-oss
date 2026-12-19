#![deny(clippy::default_numeric_fallback)]

#[cfg(verus_keep_ghost)]
use vstd::prelude::*;

#[cfg_attr(not(verus_keep_ghost), derive(Debug, PartialEq, Eq))]
#[derive(Clone, Copy)]
#[cfg_attr(verus_keep_ghost, verus_verify)]
pub(crate) struct ClaimDeltaShape {
    pub(crate) consume: usize,
    pub(crate) produce: usize,
    pub(crate) pin: usize,
}

#[cfg_attr(not(verus_keep_ghost), derive(Debug, PartialEq, Eq))]
#[derive(Clone, Copy)]
#[cfg_attr(verus_keep_ghost, verus_verify)]
pub(crate) enum ClaimDigest<'a> {
    Unclaimed,
    Digest(&'a str),
}

#[cfg_attr(not(verus_keep_ghost), derive(Debug, PartialEq, Eq))]
#[derive(Clone, Copy)]
#[cfg_attr(verus_keep_ghost, verus_verify)]
pub(crate) enum ComputedDigest<'a> {
    Unavailable,
    Digest(&'a str),
}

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
    pub(crate) action_id: &'a str,
    pub(crate) object_type: &'a str,
    pub(crate) object_key: &'a str,
    pub(crate) actor: &'a str,
    pub(crate) rule_binding: Option<&'a str>,
    pub(crate) trace: Option<TraceIdentity<'a>>,
    pub(crate) claim_binding: ClaimDigest<'a>,
}

#[cfg_attr(not(verus_keep_ghost), derive(Debug, PartialEq, Eq))]
#[cfg_attr(verus_keep_ghost, verus_verify)]
pub(crate) enum StoredCall<'a, R> {
    Empty,
    Present {
        record: R,
        identity: CallIdentity<'a>,
        same_payload: bool,
    },
}

#[cfg_attr(not(verus_keep_ghost), derive(Debug, PartialEq, Eq))]
#[cfg_attr(verus_keep_ghost, verus_verify)]
pub(crate) enum V2ReplayDecision<R> {
    Fresh,
    Replayed(R),
    ReplayMismatch,
    DeltaDigestUnbound,
}

#[cfg(verus_keep_ghost)]
verus! {
    spec fn delta_is_empty(delta: ClaimDeltaShape) -> bool {
        delta.consume == 0 && delta.produce == 0 && delta.pin == 0
    }

    spec fn optional_text_eq(left: Option<&str>, right: Option<&str>) -> bool {
        match left {
            Some(a) => match right {
                Some(b) => a@ == b@,
                None => false,
            },
            None => right.is_none(),
        }
    }

    spec fn claim_digest_eq(left: ClaimDigest, right: ClaimDigest) -> bool {
        match left {
            ClaimDigest::Unclaimed => match right {
                ClaimDigest::Unclaimed => true,
                ClaimDigest::Digest(_) => false,
            },
            ClaimDigest::Digest(a) => match right {
                ClaimDigest::Digest(b) => a@ == b@,
                ClaimDigest::Unclaimed => false,
            },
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

    spec fn delta_bound_spec(
        claimed: ClaimDigest,
        computed: ComputedDigest,
        delta: ClaimDeltaShape,
    ) -> bool {
        match claimed {
            ClaimDigest::Unclaimed => delta_is_empty(delta),
            ClaimDigest::Digest(expected) => match computed {
                ComputedDigest::Digest(actual) => expected@ == actual@,
                ComputedDigest::Unavailable => false,
            },
        }
    }

    spec fn same_call_spec(
        recorded: CallIdentity,
        call: CallIdentity,
        same_payload: bool,
    ) -> bool {
        recorded.action_id@ == call.action_id@
            && recorded.object_type@ == call.object_type@
            && recorded.object_key@ == call.object_key@
            && recorded.actor@ == call.actor@
            && optional_text_eq(recorded.rule_binding, call.rule_binding)
            && trace_eq(recorded.trace, call.trace)
            && claim_digest_eq(recorded.claim_binding, call.claim_binding)
            && same_payload
    }

    spec fn decide_replay_spec<'a, 'b, 'c, R>(
        call: CallIdentity<'a>,
        computed: ComputedDigest<'b>,
        delta: ClaimDeltaShape,
        stored: StoredCall<'c, R>,
    ) -> V2ReplayDecision<R> {
        if !delta_bound_spec(call.claim_binding, computed, delta) {
            V2ReplayDecision::DeltaDigestUnbound
        } else {
            match stored {
                StoredCall::Empty => V2ReplayDecision::Fresh,
                StoredCall::Present {
                    record,
                    identity,
                    same_payload,
                } => {
                    if same_call_spec(identity, call, same_payload) {
                        V2ReplayDecision::Replayed(record)
                    } else {
                        V2ReplayDecision::ReplayMismatch
                    }
                }
            }
        }
    }

    #[verifier::verify]
    proof fn unbound_delta_always_refuses<'a, 'b, 'c, R>(
        call: CallIdentity<'a>,
        computed: ComputedDigest<'b>,
        delta: ClaimDeltaShape,
        stored: StoredCall<'c, R>,
    )
        requires !delta_bound_spec(call.claim_binding, computed, delta),
        ensures
            decide_replay_spec(call, computed, delta, stored)
                == V2ReplayDecision::DeltaDigestUnbound,
    {}

    #[verifier::verify]
    proof fn unclaimed_nonempty_delta_refused<'b>(
        computed: ComputedDigest<'b>,
        delta: ClaimDeltaShape,
    )
        requires !delta_is_empty(delta),
        ensures !delta_bound_spec(ClaimDigest::Unclaimed, computed, delta),
    {}

    #[verifier::verify]
    proof fn claimed_missing_digest_refused<'a>(
        claimed: &'a str,
        delta: ClaimDeltaShape,
    )
        ensures
            !delta_bound_spec(
                ClaimDigest::Digest(claimed),
                ComputedDigest::Unavailable,
                delta,
            ),
    {}

    #[verifier::verify]
    proof fn fresh_iff_bound_and_empty_slot<'a, 'b, 'c, R>(
        call: CallIdentity<'a>,
        computed: ComputedDigest<'b>,
        delta: ClaimDeltaShape,
        stored: StoredCall<'c, R>,
    )
        ensures
            (decide_replay_spec(call, computed, delta, stored) == V2ReplayDecision::Fresh)
                <==> (delta_bound_spec(call.claim_binding, computed, delta)
                    && stored == StoredCall::Empty),
    {
        match stored {
            StoredCall::Empty => {},
            StoredCall::Present {
                record: _,
                identity: _,
                same_payload: _,
            } => {},
        }
    }

    #[verifier::verify]
    proof fn replayed_binds_same_delta_and_identity<'a, 'b, 'c, R>(
        call: CallIdentity<'a>,
        computed: ComputedDigest<'b>,
        delta: ClaimDeltaShape,
        record: R,
        identity: CallIdentity<'c>,
        same_payload: bool,
    )
        requires
            decide_replay_spec(
                call,
                computed,
                delta,
                StoredCall::Present {
                    record,
                    identity,
                    same_payload,
                },
            ) == V2ReplayDecision::Replayed(record),
        ensures
            delta_bound_spec(call.claim_binding, computed, delta),
            same_call_spec(identity, call, same_payload),
            delta_bound_spec(identity.claim_binding, computed, delta),
    {
        match call.claim_binding {
            ClaimDigest::Unclaimed => {
                match identity.claim_binding {
                    ClaimDigest::Unclaimed => {},
                    ClaimDigest::Digest(_) => {},
                }
            }
            ClaimDigest::Digest(_) => {
                match identity.claim_binding {
                    ClaimDigest::Unclaimed => {},
                    ClaimDigest::Digest(_) => {
                        match computed {
                            ComputedDigest::Digest(_) => {},
                            ComputedDigest::Unavailable => {},
                        }
                    }
                }
            }
        }
    }

    #[verifier::verify]
    proof fn different_identity_refuses_replay<'a, 'b, 'c, R>(
        call: CallIdentity<'a>,
        computed: ComputedDigest<'b>,
        delta: ClaimDeltaShape,
        record: R,
        identity: CallIdentity<'c>,
        same_payload: bool,
    )
        requires
            delta_bound_spec(call.claim_binding, computed, delta),
            !same_call_spec(identity, call, same_payload),
        ensures
            decide_replay_spec(
                call,
                computed,
                delta,
                StoredCall::Present {
                    record,
                    identity,
                    same_payload,
                },
            ) == V2ReplayDecision::ReplayMismatch,
    {}
}

#[cfg_attr(verus_keep_ghost, verus_spec(result => ensures
    result == delta_is_empty(delta),
))]
const fn is_empty_delta(delta: ClaimDeltaShape) -> bool {
    delta.consume == 0 && delta.produce == 0 && delta.pin == 0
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
    result == claim_digest_eq(left, right),
))]
fn same_claim_digest(left: ClaimDigest<'_>, right: ClaimDigest<'_>) -> bool {
    match (left, right) {
        (ClaimDigest::Unclaimed, ClaimDigest::Unclaimed) => true,
        (ClaimDigest::Digest(a), ClaimDigest::Digest(b)) => a == b,
        (ClaimDigest::Unclaimed, ClaimDigest::Digest(_))
        | (ClaimDigest::Digest(_), ClaimDigest::Unclaimed) => false,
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
    result == delta_bound_spec(claimed, computed, delta),
))]
pub(crate) fn claim_delta_bound(
    claimed: ClaimDigest<'_>,
    computed: ComputedDigest<'_>,
    delta: ClaimDeltaShape,
) -> bool {
    match claimed {
        ClaimDigest::Unclaimed => is_empty_delta(delta),
        ClaimDigest::Digest(expected) => match computed {
            ComputedDigest::Digest(actual) => expected == actual,
            ComputedDigest::Unavailable => false,
        },
    }
}

#[cfg_attr(verus_keep_ghost, verus_spec(result => ensures
    result == same_call_spec(*recorded, *call, same_payload),
))]
fn same_call_identity(
    recorded: &CallIdentity<'_>,
    call: &CallIdentity<'_>,
    same_payload: bool,
) -> bool {
    recorded.action_id == call.action_id
        && recorded.object_type == call.object_type
        && recorded.object_key == call.object_key
        && recorded.actor == call.actor
        && same_optional_text(recorded.rule_binding, call.rule_binding)
        && same_trace(recorded.trace, call.trace)
        && same_claim_digest(recorded.claim_binding, call.claim_binding)
        && same_payload
}

#[cfg_attr(verus_keep_ghost, verus_spec(result => ensures
    result == decide_replay_spec(*call, computed, delta, stored),
))]
pub(crate) fn decide_v2_replay<R>(
    call: &CallIdentity<'_>,
    computed: ComputedDigest<'_>,
    delta: ClaimDeltaShape,
    stored: StoredCall<'_, R>,
) -> V2ReplayDecision<R> {
    if !claim_delta_bound(call.claim_binding, computed, delta) {
        return V2ReplayDecision::DeltaDigestUnbound;
    }
    match stored {
        StoredCall::Empty => V2ReplayDecision::Fresh,
        StoredCall::Present {
            record,
            identity,
            same_payload,
        } => {
            if same_call_identity(&identity, call, same_payload) {
                V2ReplayDecision::Replayed(record)
            } else {
                V2ReplayDecision::ReplayMismatch
            }
        }
    }
}
