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
    Unreadable,
    Present {
        record: R,
        identity: CallIdentity<'a>,
        effect_kind: Option<&'a str>,
        payloads: (&'a str, &'a str),
    },
}

#[cfg_attr(not(verus_keep_ghost), derive(Debug, PartialEq, Eq))]
#[derive(Clone, Copy)]
#[cfg_attr(verus_keep_ghost, verus_verify)]
pub(crate) enum ReplaySlot {
    Empty,
    Present,
    Unreadable,
}

#[cfg_attr(not(verus_keep_ghost), derive(Debug, PartialEq, Eq))]
#[derive(Clone, Copy)]
#[cfg_attr(verus_keep_ghost, verus_verify)]
pub(crate) struct NamedCall<'a> {
    pub(crate) identity: CallIdentity<'a>,
    pub(crate) computed: ComputedDigest<'a>,
    pub(crate) delta: ClaimDeltaShape,
    pub(crate) earlier: Option<&'a str>,
}

#[cfg_attr(not(verus_keep_ghost), derive(Debug, PartialEq, Eq))]
#[derive(Clone, Copy)]
#[cfg_attr(verus_keep_ghost, verus_verify)]
pub(crate) struct GeneratedCall<'a> {
    pub(crate) action_id: &'a str,
    pub(crate) object_type: &'a str,
    pub(crate) fixed_object: Option<(&'a str, &'a str)>,
    pub(crate) actor: &'a str,
    pub(crate) trace: Option<TraceIdentity<'a>>,
}

#[cfg_attr(not(verus_keep_ghost), derive(Debug, PartialEq, Eq))]
#[derive(Clone, Copy)]
#[cfg_attr(verus_keep_ghost, verus_verify)]
pub(crate) enum CallRequest<'a> {
    Named(NamedCall<'a>),
    Generated(GeneratedCall<'a>),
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
            forall |earlier: Option<&str>, effect_kind: Option<&str>|
                #[trigger] decide_replay_spec(
                    CallRequest::Named(NamedCall { identity: approved.identity, computed, delta, earlier }),
                    StoredCall::Present { record, identity: submitted.identity, effect_kind, payloads: inputs },
                ) == V2ReplayDecision::Replayed(record),
    {}

    spec fn with_claim<'a>(call: CallIdentity<'a>, claim_binding: ClaimDigest<'a>) -> CallIdentity<'a> {
        CallIdentity { claim_binding, ..call }
    }

    spec fn same_named_spec(recorded: CallIdentity, call: NamedCall, payloads: (&str, &str)) -> bool {
        same_call_spec(recorded, call.identity, payloads)
            || match call.earlier {
                Some(earlier) => same_call_spec(
                    recorded, with_claim(call.identity, ClaimDigest::Digest(earlier)), payloads),
                None => false,
            }
    }

    spec fn fixed_object_matches(recorded: CallIdentity, fixed: Option<(&str, &str)>) -> bool {
        match fixed {
            None => true,
            Some((object_type, object_key)) => recorded.object_type@ == object_type@
                && recorded.object_key@ == object_key@,
        }
    }

    spec fn same_generated_spec(
        recorded: CallIdentity, effect_kind: Option<&str>, call: GeneratedCall, payloads: (&str, &str),
    ) -> bool {
        optional_text_eq(effect_kind, Some("v2"))
            && recorded.action_id@ == call.action_id@
            && recorded.object_type@ == call.object_type@
            && fixed_object_matches(recorded, call.fixed_object)
            && recorded.actor@ == call.actor@
            && trace_eq(recorded.trace, call.trace)
            && payloads.0@ == payloads.1@
    }

    spec fn same_request_spec(
        recorded: CallIdentity, effect_kind: Option<&str>, request: CallRequest, payloads: (&str, &str),
    ) -> bool {
        match request {
            CallRequest::Named(call) => same_named_spec(recorded, call, payloads),
            CallRequest::Generated(call) => same_generated_spec(recorded, effect_kind, call, payloads),
        }
    }

    spec fn request_bound(request: CallRequest) -> bool {
        match request {
            CallRequest::Named(call) =>
                delta_bound_spec(call.identity.claim_binding, call.computed, call.delta),
            CallRequest::Generated(_) => true,
        }
    }

    pub(crate) closed spec fn decide_replay_spec<'a, 'b, R>(
        request: CallRequest<'a>,
        stored: StoredCall<'b, R>,
    ) -> V2ReplayDecision<R> {
        if !request_bound(request) {
            V2ReplayDecision::DeltaDigestUnbound
        } else {
            match stored {
                StoredCall::Empty => V2ReplayDecision::Fresh,
                StoredCall::Unreadable => V2ReplayDecision::ReplayMismatch,
                StoredCall::Present { record, identity, effect_kind, payloads } =>
                    if same_request_spec(identity, effect_kind, request, payloads) {
                        V2ReplayDecision::Replayed(record)
                    } else {
                        V2ReplayDecision::ReplayMismatch
                    },
            }
        }
    }

    #[verifier::verify]
    proof fn unbound_delta_always_refuses<'a, 'b, R>(
        request: CallRequest<'a>,
        stored: StoredCall<'b, R>,
    )
        requires !request_bound(request),
        ensures decide_replay_spec(request, stored) == V2ReplayDecision::DeltaDigestUnbound,
    {}

    #[verifier::verify]
    proof fn replayed_binds_same_delta_and_identity<'a, 'b, R>(
        call: NamedCall<'a>,
        record: R,
        identity: CallIdentity<'b>,
        effect_kind: Option<&'b str>,
        payloads: (&'b str, &'b str),
    )
        requires
            decide_replay_spec(
                CallRequest::Named(call),
                StoredCall::Present { record, identity, effect_kind, payloads },
            ) == V2ReplayDecision::Replayed(record),
        ensures
            delta_bound_spec(call.identity.claim_binding, call.computed, call.delta),
            same_named_spec(identity, call, payloads),
            call.earlier.is_none() ==> same_call_spec(identity, call.identity, payloads)
                && delta_bound_spec(identity.claim_binding, call.computed, call.delta),
    {}

    #[verifier::verify]
    proof fn different_identity_refuses_replay<'a, 'b, R>(
        call: NamedCall<'a>,
        record: R,
        identity: CallIdentity<'b>,
        effect_kind: Option<&'b str>,
        payloads: (&'b str, &'b str),
    )
        requires
            delta_bound_spec(call.identity.claim_binding, call.computed, call.delta),
            !same_named_spec(identity, call, payloads),
        ensures
            decide_replay_spec(
                CallRequest::Named(call),
                StoredCall::Present { record, identity, effect_kind, payloads },
            ) == V2ReplayDecision::ReplayMismatch,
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
    proof fn fresh_iff_bound_and_empty_slot<'a, 'b, R>(
        request: CallRequest<'a>,
        stored: StoredCall<'b, R>,
    )
        ensures
            (decide_replay_spec(request, stored) == V2ReplayDecision::Fresh)
                <==> (request_bound(request) && stored == StoredCall::Empty),
    {
        match stored {
            StoredCall::Empty => {},
            StoredCall::Unreadable => {},
            StoredCall::Present { record: _, identity: _, effect_kind: _, payloads: _ } => {},
        }
    }

    pub(crate) closed spec fn replay_slot_matches(
        version: u64,
        has_values: bool,
        slot: ReplaySlot,
    ) -> bool {
        (slot == ReplaySlot::Empty <==> (version == 0 && !has_values))
            && (slot == ReplaySlot::Present <==> (version != 0 && has_values))
            && (slot == ReplaySlot::Unreadable <==> (version != 0 && !has_values
                || version == 0 && has_values))
    }

    spec fn stored_from<R>(slot: ReplaySlot, stored: StoredCall<R>) -> bool {
        match slot {
            ReplaySlot::Empty => stored == StoredCall::<R>::Empty,
            ReplaySlot::Unreadable => stored == StoredCall::<R>::Unreadable,
            ReplaySlot::Present => stored != StoredCall::<R>::Empty,
        }
    }

    #[verifier::verify]
    proof fn only_a_never_used_slot_is_fresh<'a, 'b, R>(
        version: u64, has_values: bool, slot: ReplaySlot,
        request: CallRequest<'a>, stored: StoredCall<'b, R>,
    )
        requires
            replay_slot_matches(version, has_values, slot),
            stored_from(slot, stored),
        ensures
            (decide_replay_spec(request, stored) == V2ReplayDecision::Fresh)
                <==> (request_bound(request) && version == 0 && !has_values),
    {
        fresh_iff_bound_and_empty_slot(request, stored);
    }

    #[verifier::verify]
    proof fn a_deleted_record_still_takes_its_slot(version: u64, slot: ReplaySlot)
        requires version > 0, replay_slot_matches(version, false, slot),
        ensures slot == ReplaySlot::Unreadable,
    {}

    pub(crate) struct AskedTrace {
        pub(crate) trace_id: Seq<char>,
        pub(crate) intent_ref: Option<Seq<char>>,
        pub(crate) session_digest: Option<Seq<char>>,
    }

    pub(crate) struct AskedClaim {
        pub(crate) mode: int,
        pub(crate) declared_type: Seq<char>,
        pub(crate) canonical_type: Seq<char>,
        pub(crate) object_id: Seq<char>,
    }

    pub(crate) struct Asked {
        pub(crate) action: Seq<char>,
        pub(crate) object_type: Seq<char>,
        pub(crate) object_key: Seq<char>,
        pub(crate) actor: Seq<char>,
        pub(crate) rule: Option<Seq<char>>,
        pub(crate) trace: Option<AskedTrace>,
        pub(crate) input: int,
        pub(crate) claimed: bool,
        pub(crate) claims: Seq<AskedClaim>,
        pub(crate) earlier_allowed: bool,
    }

    pub(crate) struct Kept {
        pub(crate) asked: Asked,
        pub(crate) declared_claims: bool,
        pub(crate) effect_kind: Option<Seq<char>>,
    }

    pub(crate) type NamedClaims = Seq<(int, Seq<char>, Seq<char>)>;

    pub(crate) struct Encoding {
        pub(crate) text: spec_fn(int) -> Seq<char>,
        pub(crate) digest: spec_fn(NamedClaims) -> Seq<char>,
    }

    spec fn canonical_claims(asked: Asked) -> NamedClaims {
        asked.claims.map_values(|c: AskedClaim| (c.mode, c.canonical_type, c.object_id))
    }

    spec fn declared_claims(asked: Asked) -> NamedClaims {
        asked.claims.map_values(|c: AskedClaim| (c.mode, c.declared_type, c.object_id))
    }

    spec fn kept_claims(kept: Kept) -> NamedClaims {
        if kept.declared_claims { declared_claims(kept.asked) } else { canonical_claims(kept.asked) }
    }

    spec fn optional_view(text: Option<&str>) -> Option<Seq<char>> {
        match text {
            Some(text) => Some(text@),
            None => None,
        }
    }

    spec fn trace_view(trace: Option<TraceIdentity>) -> Option<AskedTrace> {
        match trace {
            Some(trace) => Some(AskedTrace {
                trace_id: trace.trace_id@,
                intent_ref: optional_view(trace.intent_ref),
                session_digest: optional_view(trace.session_digest),
            }),
            None => None,
        }
    }

    spec fn claim_shows(binding: ClaimDigest, claimed: bool, claims: NamedClaims, by: Encoding) -> bool {
        match binding {
            ClaimDigest::Unclaimed => !claimed,
            ClaimDigest::Digest(digest) => claimed && digest@ == (by.digest)(claims),
        }
    }

    spec fn identity_shows(identity: CallIdentity, asked: Asked, claims: NamedClaims, by: Encoding) -> bool {
        identity.action_id@ == asked.action
            && identity.object_type@ == asked.object_type
            && identity.object_key@ == asked.object_key
            && identity.actor@ == asked.actor
            && optional_view(identity.rule_binding) == asked.rule
            && trace_view(identity.trace) == asked.trace
            && claim_shows(identity.claim_binding, asked.claimed, claims, by)
    }

    spec fn earlier_shows(earlier: Option<&str>, asked: Asked, by: Encoding) -> bool {
        match earlier {
            Some(digest) => names_earlier_claims(asked)
                && digest@ == (by.digest)(declared_claims(asked)),
            None => !names_earlier_claims(asked),
        }
    }

    spec fn names_earlier_claims(asked: Asked) -> bool {
        asked.earlier_allowed && declared_claims(asked) != canonical_claims(asked)
    }

    spec fn same_apart_from_claims(kept: Asked, asked: Asked, by: Encoding) -> bool {
        kept.action == asked.action
            && kept.object_type == asked.object_type
            && kept.object_key == asked.object_key
            && kept.actor == asked.actor
            && kept.rule == asked.rule
            && kept.trace == asked.trace
            && (by.text)(kept.input) == (by.text)(asked.input)
    }

    spec fn same_claims(kept: Kept, asked: Asked, by: Encoding) -> bool {
        kept.asked.claimed == asked.claimed
            && (asked.claimed ==>
                (by.digest)(kept_claims(kept)) == (by.digest)(canonical_claims(asked)))
    }

    spec fn repeats_named(kept: Kept, asked: Asked, by: Encoding) -> bool {
        same_apart_from_claims(kept.asked, asked, by) && same_claims(kept, asked, by)
    }

    spec fn repeats_earlier_claims(kept: Kept, asked: Asked, by: Encoding) -> bool {
        same_apart_from_claims(kept.asked, asked, by)
            && names_earlier_claims(asked)
            && kept.asked.claimed
            && (by.digest)(kept_claims(kept)) == (by.digest)(declared_claims(asked))
    }

    spec fn repeats_generated(kept: Kept, asked: Asked, fixed: bool, by: Encoding) -> bool {
        kept.effect_kind == Some("v2"@)
            && kept.asked.action == asked.action
            && kept.asked.object_type == asked.object_type
            && (fixed ==> kept.asked.object_key == asked.object_key)
            && kept.asked.actor == asked.actor
            && kept.asked.trace == asked.trace
            && (by.text)(kept.asked.input) == (by.text)(asked.input)
    }

    proof fn equal_views_are_equal_texts(left: Option<&str>, right: Option<&str>)
        ensures optional_text_eq(left, right) <==> optional_view(left) == optional_view(right),
    {}

    proof fn equal_views_are_equal_traces(left: Option<TraceIdentity>, right: Option<TraceIdentity>)
        ensures trace_eq(left, right) <==> trace_view(left) == trace_view(right),
    {
        if let (Some(a), Some(b)) = (left, right) {
            equal_views_are_equal_texts(a.intent_ref, b.intent_ref);
            equal_views_are_equal_texts(a.session_digest, b.session_digest);
        }
    }

    #[verifier::verify]
    proof fn a_named_call_gets_exactly_the_record_it_repeats<'a, 'b, R>(
        kept: Kept, asked: Asked, by: Encoding, call: NamedCall<'a>, record: R,
        identity: CallIdentity<'b>, effect_kind: Option<&'b str>, payloads: (&'b str, &'b str),
    )
        requires
            identity_shows(identity, kept.asked, kept_claims(kept), by),
            identity_shows(call.identity, asked, canonical_claims(asked), by),
            earlier_shows(call.earlier, asked, by),
            payloads.0@ == (by.text)(kept.asked.input),
            payloads.1@ == (by.text)(asked.input),
            delta_bound_spec(call.identity.claim_binding, call.computed, call.delta),
        ensures
            decide_replay_spec(CallRequest::Named(call),
                StoredCall::Present { record, identity, effect_kind, payloads })
                == if repeats_named(kept, asked, by) || repeats_earlier_claims(kept, asked, by) {
                    V2ReplayDecision::Replayed(record)
                } else {
                    V2ReplayDecision::ReplayMismatch
                },
    {
        equal_views_are_equal_texts(identity.rule_binding, call.identity.rule_binding);
        equal_views_are_equal_traces(identity.trace, call.identity.trace);
    }

    #[verifier::verify]
    proof fn a_generated_call_gets_exactly_the_record_it_repeats<'a, 'b, R>(
        kept: Kept, asked: Asked, by: Encoding, call: GeneratedCall<'a>, record: R,
        identity: CallIdentity<'b>, effect_kind: Option<&'b str>, payloads: (&'b str, &'b str),
    )
        requires
            identity_shows(identity, kept.asked, kept_claims(kept), by),
            optional_view(effect_kind) == kept.effect_kind,
            call.action_id@ == asked.action,
            call.object_type@ == asked.object_type,
            call.actor@ == asked.actor,
            trace_view(call.trace) == asked.trace,
            match call.fixed_object {
                Some((object_type, object_key)) =>
                    object_type@ == asked.object_type && object_key@ == asked.object_key,
                None => true,
            },
            payloads.0@ == (by.text)(kept.asked.input),
            payloads.1@ == (by.text)(asked.input),
        ensures
            decide_replay_spec(CallRequest::Generated(call),
                StoredCall::Present { record, identity, effect_kind, payloads })
                == if repeats_generated(kept, asked, call.fixed_object.is_some(), by) {
                    V2ReplayDecision::Replayed(record)
                } else {
                    V2ReplayDecision::ReplayMismatch
                },
    {
        equal_views_are_equal_texts(effect_kind, Some("v2"));
        equal_views_are_equal_traces(identity.trace, call.trace);
    }

    spec fn kept_now(asked: Asked, effect_kind: Option<Seq<char>>) -> Kept {
        Kept { asked, declared_claims: false, effect_kind }
    }

    #[verifier::verify]
    proof fn repeating_a_named_call_is_an_equivalence(
        a: Asked, b: Asked, c: Asked, kind: Option<Seq<char>>, by: Encoding,
    )
        ensures
            repeats_named(kept_now(a, kind), a, by),
            repeats_named(kept_now(a, kind), b, by) ==> repeats_named(kept_now(b, kind), a, by),
            repeats_named(kept_now(a, kind), b, by) && repeats_named(kept_now(b, kind), c, by)
                ==> repeats_named(kept_now(a, kind), c, by),
    {}

    #[verifier::verify]
    proof fn only_the_generated_form_reads_the_effect_kind(
        kept: Kept, asked: Asked, fixed: bool, other: Option<Seq<char>>, by: Encoding,
    )
        ensures
            repeats_named(kept, asked, by)
                == repeats_named(Kept { effect_kind: other, ..kept }, asked, by),
            other != Some("v2"@)
                ==> !repeats_generated(Kept { effect_kind: other, ..kept }, asked, fixed, by),
    {
        assert(kept_claims(kept) == kept_claims(Kept { effect_kind: other, ..kept }));
    }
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
    result == same_named_spec(*recorded, *call, payloads),
))]
fn same_named_call(
    recorded: &CallIdentity<'_>,
    call: &NamedCall<'_>,
    payloads: (&str, &str),
) -> bool {
    if same_call_identity(recorded, &call.identity, payloads) {
        return true;
    }
    let Some(earlier) = call.earlier else {
        return false;
    };
    let before = CallIdentity {
        action_id: call.identity.action_id,
        object_type: call.identity.object_type,
        object_key: call.identity.object_key,
        actor: call.identity.actor,
        rule_binding: call.identity.rule_binding,
        trace: call.identity.trace,
        claim_binding: ClaimDigest::Digest(earlier),
    };
    same_call_identity(recorded, &before, payloads)
}

#[cfg_attr(verus_keep_ghost, verus_spec(result => ensures
    result == same_generated_spec(*recorded, effect_kind, *call, payloads),
))]
fn same_generated_call(
    recorded: &CallIdentity<'_>,
    effect_kind: Option<&str>,
    call: &GeneratedCall<'_>,
    payloads: (&str, &str),
) -> bool {
    let fixed_matches = match call.fixed_object {
        None => true,
        Some((object_type, object_key)) => {
            recorded.object_type == object_type && recorded.object_key == object_key
        }
    };
    same_optional_text(effect_kind, Some("v2"))
        && recorded.action_id == call.action_id
        && recorded.object_type == call.object_type
        && fixed_matches
        && recorded.actor == call.actor
        && same_trace(recorded.trace, call.trace)
        && payloads.0 == payloads.1
}

#[cfg_attr(verus_keep_ghost, verus_spec(result => ensures
    replay_slot_matches(version, has_values, result),
))]
pub(crate) const fn classify_replay_slot(version: u64, has_values: bool) -> ReplaySlot {
    match (version, has_values) {
        (0, false) => ReplaySlot::Empty,
        (0, true) | (_, false) => ReplaySlot::Unreadable,
        (_, true) => ReplaySlot::Present,
    }
}

#[cfg_attr(verus_keep_ghost, verus_spec(result => ensures
    result == decide_replay_spec(*request, stored),
))]
pub(crate) fn decide_v2_replay<R>(
    request: &CallRequest<'_>,
    stored: StoredCall<'_, R>,
) -> V2ReplayDecision<R> {
    let bound = match request {
        CallRequest::Named(call) => {
            claim_delta_bound(call.identity.claim_binding, call.computed, call.delta)
        }
        CallRequest::Generated(_) => true,
    };
    if !bound {
        return V2ReplayDecision::DeltaDigestUnbound;
    }
    match stored {
        StoredCall::Empty => V2ReplayDecision::Fresh,
        StoredCall::Unreadable => V2ReplayDecision::ReplayMismatch,
        StoredCall::Present {
            record,
            identity,
            effect_kind,
            payloads,
        } => {
            let same = match request {
                CallRequest::Named(call) => same_named_call(&identity, call, payloads),
                CallRequest::Generated(call) => {
                    same_generated_call(&identity, effect_kind, call, payloads)
                }
            };
            if same {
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
