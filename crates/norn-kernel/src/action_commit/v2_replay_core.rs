#![deny(clippy::default_numeric_fallback)]
#![cfg_attr(verus_keep_ghost, feature(proc_macro_hygiene))]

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
pub(crate) enum SourceCheck {
    Incomplete,
    Changed(usize, u64, u64),
    Current,
}

#[cfg_attr(not(verus_keep_ghost), derive(Debug, PartialEq, Eq))]
#[cfg_attr(verus_keep_ghost, verus_verify)]
pub(crate) struct AuthorizedCall<'a> {
    pub(crate) identity: CallIdentity<'a>,
    pub(crate) slot: &'a str,
    pub(crate) turn: &'a str,
    pub(crate) artifact: Option<&'a str>,
    pub(crate) version: Option<&'a str>,
}

#[cfg_attr(not(verus_keep_ghost), derive(Debug, PartialEq, Eq))]
#[cfg_attr(verus_keep_ghost, verus_verify)]
pub(crate) enum StoredCall<'a, R> {
    Empty,
    Present {
        record: R,
        identity: CallIdentity<'a>,
        payloads: (&'a str, &'a str),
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

    pub(crate) closed spec fn delta_bound_spec(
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
        payloads: (&str, &str),
    ) -> bool {
        recorded.action_id@ == call.action_id@
            && recorded.object_type@ == call.object_type@
            && recorded.object_key@ == call.object_key@
            && recorded.actor@ == call.actor@
            && optional_text_eq(recorded.rule_binding, call.rule_binding)
            && trace_eq(recorded.trace, call.trace)
            && claim_digest_eq(recorded.claim_binding, call.claim_binding)
            && payloads.0@ == payloads.1@
    }

    pub(crate) closed spec fn authorized_call_matches(
        approved: AuthorizedCall, submitted: AuthorizedCall, inputs: (&str, &str),
    ) -> bool {
        same_call_spec(submitted.identity, approved.identity, inputs)
            && approved.slot@ == submitted.slot@
            && approved.turn@ == submitted.turn@
            && optional_text_eq(approved.artifact, submitted.artifact)
            && optional_text_eq(approved.version, submitted.version)
    }

    spec fn source_prefix<K>(sources: Seq<(K, u64)>, live: Seq<u64>, end: int) -> bool {
        0 <= end <= sources.len() && end <= live.len()
            && forall |i: int| 0 <= i < end ==> #[trigger] live[i] == sources[i].1
    }

    pub(crate) closed spec fn publication_check<K>(
        sources: Seq<(K, u64)>, live: Seq<u64>, result: SourceCheck,
    ) -> bool {
        match result {
            SourceCheck::Incomplete => sources.len() != live.len(),
            SourceCheck::Changed(i, expected, actual) =>
                sources.len() == live.len() && (i as int) < sources.len()
                && source_prefix(sources, live, i as int)
                && sources[i as int].1 == expected && live[i as int] == actual && actual != expected,
            SourceCheck::Current => sources.len() == live.len()
                && source_prefix(sources, live, sources.len() as int),
        }
    }

    #[verifier::verify]
    pub(crate) proof fn publication_requires_every_current_source<K>(
        sources: Seq<(K, u64)>, live: Seq<u64>, result: SourceCheck,
    )
        requires publication_check(sources, live, result),
        ensures (result == SourceCheck::Current)
            <==> (sources.len() == live.len()
                && (forall |i: int| 0 <= i < sources.len() ==> #[trigger] live[i] == sources[i].1)),
    {
        if let SourceCheck::Changed(i, expected, actual) = result {
            assert(live[i as int] != sources[i as int].1);
        }
    }

    #[verifier::verify]
    proof fn published_request_replays_its_record<'a, 'b, 'c, R>(
        approved: AuthorizedCall<'a>, submitted: AuthorizedCall<'b>, inputs: (&'b str, &'b str),
        delta: ClaimDeltaShape, computed: ComputedDigest<'c>, record: R,
    )
        requires
            authorized_call_matches(approved, submitted, inputs),
            delta_bound_spec(approved.identity.claim_binding, computed, delta),
        ensures
            approved.identity.actor@ == submitted.identity.actor@,
            approved.identity.action_id@ == submitted.identity.action_id@,
            approved.identity.object_type@ == submitted.identity.object_type@,
            approved.identity.object_key@ == submitted.identity.object_key@,
            approved.turn@ == submitted.turn@,
            approved.slot@ == submitted.slot@,
            inputs.0@ == inputs.1@,
            decide_replay_spec(approved.identity, computed, delta, StoredCall::Present {
                record, identity: submitted.identity, payloads: inputs,
            }) == V2ReplayDecision::Replayed(record),
    {}

    pub(crate) closed spec fn decide_replay_spec<'a, 'b, 'c, R>(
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
                    payloads,
                } => {
                    if same_call_spec(identity, call, payloads) {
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
                payloads: _,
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
        payloads: (&'c str, &'c str),
    )
        requires
            decide_replay_spec(
                call,
                computed,
                delta,
                StoredCall::Present {
                    record,
                    identity,
                    payloads,
                },
            ) == V2ReplayDecision::Replayed(record),
        ensures
            delta_bound_spec(call.claim_binding, computed, delta),
            same_call_spec(identity, call, payloads),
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
        payloads: (&'c str, &'c str),
    )
        requires
            delta_bound_spec(call.claim_binding, computed, delta),
            !same_call_spec(identity, call, payloads),
        ensures
            decide_replay_spec(
                call,
                computed,
                delta,
                StoredCall::Present {
                    record,
                    identity,
                    payloads,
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
    result == same_call_spec(*recorded, *call, payloads),
))]
fn same_call_identity(
    recorded: &CallIdentity<'_>,
    call: &CallIdentity<'_>,
    payloads: (&str, &str),
) -> bool {
    recorded.action_id == call.action_id
        && recorded.object_type == call.object_type
        && recorded.object_key == call.object_key
        && recorded.actor == call.actor
        && same_optional_text(recorded.rule_binding, call.rule_binding)
        && same_trace(recorded.trace, call.trace)
        && same_claim_digest(recorded.claim_binding, call.claim_binding)
        && payloads.0 == payloads.1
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
            payloads,
        } => {
            if same_call_identity(&identity, call, payloads) {
                V2ReplayDecision::Replayed(record)
            } else {
                V2ReplayDecision::ReplayMismatch
            }
        }
    }
}

#[cfg_attr(verus_keep_ghost, verus_spec(result => ensures
    result == authorized_call_matches(*approved, *submitted, inputs),
))]
pub(crate) fn same_authorized_call(
    approved: &AuthorizedCall<'_>,
    submitted: &AuthorizedCall<'_>,
    inputs: (&str, &str),
) -> bool {
    same_call_identity(&submitted.identity, &approved.identity, inputs)
        && approved.slot == submitted.slot
        && approved.turn == submitted.turn
        && same_optional_text(approved.artifact, submitted.artifact)
        && same_optional_text(approved.version, submitted.version)
}

#[cfg_attr(verus_keep_ghost, verus_spec(result => ensures
    result == (if staged == Some(expected) { Some(expected) } else { None }),
))]
pub(crate) fn reusable_source_version(expected: u64, staged: Option<u64>) -> Option<u64> {
    match staged {
        Some(held) if held == expected => Some(held),
        Some(_) | None => None,
    }
}

#[cfg_attr(verus_keep_ghost, verus_spec(result => ensures
    publication_check(sources@, live@, result),
))]
pub(crate) fn check_publication_sources<K>(sources: &[(K, u64)], live: &[u64]) -> SourceCheck {
    if sources.len() != live.len() {
        return SourceCheck::Incomplete;
    }
    let mut i = 0_usize;
    #[cfg_attr(verus_keep_ghost, verus_spec(
        invariant
            sources@.len() == live@.len(),
            source_prefix(sources@, live@, i as int),
        decreases sources.len() - i,
    ))]
    while i < sources.len() {
        let (Some((_, expected)), Some(actual)) = (sources.get(i), live.get(i)) else {
            return SourceCheck::Incomplete;
        };
        if *expected != *actual {
            return SourceCheck::Changed(i, *expected, *actual);
        }
        #[cfg(verus_keep_ghost)]
        proof! {
            assert forall|j: int| 0 <= j < (i as int) + 1
                implies #[trigger] live@[j] == sources@[j].1 by {
                if j == i as int {
                    assert(live@[j] == *actual);
                    assert(sources@[j].1 == *expected);
                }
            }
        }
        i = i.saturating_add(1);
    }
    SourceCheck::Current
}
