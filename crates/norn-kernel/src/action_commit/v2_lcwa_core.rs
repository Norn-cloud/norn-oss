#![deny(clippy::default_numeric_fallback)]

#[cfg(verus_keep_ghost)]
use vstd::prelude::*;

#[cfg_attr(not(verus_keep_ghost), derive(Debug, PartialEq, Eq))]
#[derive(Clone, Copy)]
#[cfg_attr(verus_keep_ghost, verus_verify)]
pub(crate) enum TriVal {
    False,
    Unknown,
    True,
}

#[cfg_attr(not(verus_keep_ghost), derive(Debug, PartialEq, Eq))]
#[derive(Clone, Copy)]
#[cfg_attr(verus_keep_ghost, verus_verify)]
pub(crate) enum ClosureState {
    Closed,
    Open,
    Stale,
    Redacted,
}

#[cfg_attr(not(verus_keep_ghost), derive(Debug, PartialEq, Eq))]
#[derive(Clone, Copy)]
#[cfg_attr(verus_keep_ghost, verus_verify)]
pub(crate) enum UnknownGate {
    Refuse,
    RequireApproval,
}

#[cfg_attr(not(verus_keep_ghost), derive(Debug, PartialEq, Eq))]
#[derive(Clone, Copy)]
#[cfg_attr(verus_keep_ghost, verus_verify)]
pub(crate) enum LawGate {
    Admit,
    Violated,
    EvidenceMissing,
    NeedsApproval,
}

#[cfg(verus_keep_ghost)]
#[cfg_attr(verus_keep_ghost, verus_verify)]
enum RecordDecision<K, V> {
    Put(K, V, Option<bool>),
    Delete(K),
}

#[cfg(verus_keep_ghost)]
verus! {
    spec fn spec_not(a: TriVal) -> TriVal {
        if a == TriVal::True {
            TriVal::False
        } else if a == TriVal::False {
            TriVal::True
        } else {
            TriVal::Unknown
        }
    }

    spec fn spec_and(a: TriVal, b: TriVal) -> TriVal {
        if a == TriVal::False || b == TriVal::False {
            TriVal::False
        } else if a == TriVal::True && b == TriVal::True {
            TriVal::True
        } else {
            TriVal::Unknown
        }
    }

    spec fn spec_or(a: TriVal, b: TriVal) -> TriVal {
        if a == TriVal::True || b == TriVal::True {
            TriVal::True
        } else if a == TriVal::False && b == TriVal::False {
            TriVal::False
        } else {
            TriVal::Unknown
        }
    }

    spec fn info_leq(a: TriVal, b: TriVal) -> bool {
        a == TriVal::Unknown || a == b
    }

    spec fn spec_closed(closure: ClosureState) -> bool {
        closure == ClosureState::Closed
    }

    spec fn closure_tightens(before: ClosureState, after: ClosureState) -> bool {
        spec_closed(before) ==> spec_closed(after)
    }

    spec fn observation_grows(
        found_before: bool,
        before: ClosureState,
        found_after: bool,
        after: ClosureState,
    ) -> bool {
        (found_before ==> found_after)
            && closure_tightens(before, after)
            && (spec_closed(before) ==> found_after == found_before)
    }

    spec fn spec_exists(has_witness: bool, closure: ClosureState) -> TriVal {
        if has_witness {
            TriVal::True
        } else if spec_closed(closure) {
            TriVal::False
        } else {
            TriVal::Unknown
        }
    }

    spec fn spec_forall(has_counterexample: bool, closure: ClosureState) -> TriVal {
        if has_counterexample {
            TriVal::False
        } else if spec_closed(closure) {
            TriVal::True
        } else {
            TriVal::Unknown
        }
    }

    spec fn fresh(watermark_ms: u64, now_ms: u64, max_lag_ms: u64) -> bool {
        now_ms >= watermark_ms && now_ms as int - watermark_ms as int <= max_lag_ms as int
    }

    spec fn spec_watermark(
        watermark_ms: u64,
        now_ms: u64,
        max_lag_ms: u64,
        filter_matches: bool,
    ) -> ClosureState {
        if !filter_matches {
            ClosureState::Open
        } else if fresh(watermark_ms, now_ms, max_lag_ms) {
            ClosureState::Closed
        } else {
            ClosureState::Stale
        }
    }

    spec fn spec_gate(verdict: TriVal, policy: UnknownGate) -> LawGate {
        if verdict == TriVal::True {
            LawGate::Admit
        } else if verdict == TriVal::False {
            LawGate::Violated
        } else if policy == UnknownGate::Refuse {
            LawGate::EvidenceMissing
        } else {
            LawGate::NeedsApproval
        }
    }

    spec fn next_observation(
        previous: Option<(TriVal, UnknownGate)>, existential: bool,
        found: bool, closure: ClosureState, policy: UnknownGate,
    ) -> (TriVal, UnknownGate) {
        let (prior, held) = match previous {
            Some(pair) => pair,
            None => (if existential { TriVal::False } else { TriVal::True }, UnknownGate::RequireApproval),
        };
        let verdict = if existential {
            spec_or(prior, spec_exists(found, closure))
        } else {
            spec_and(prior, spec_forall(found, closure))
        };
        (verdict, if held == UnknownGate::Refuse { UnknownGate::Refuse } else { policy })
    }

    spec fn fold_observations(rows: Seq<(bool, ClosureState, UnknownGate)>, existential: bool) -> (TriVal, UnknownGate)
        decreases rows.len(),
    {
        if rows.len() == 0 {
            (if existential { TriVal::False } else { TriVal::True }, UnknownGate::RequireApproval)
        } else {
            let (found, closure, policy) = rows.last();
            let previous = if rows.len() == 1 { None } else {
                Some(fold_observations(rows.drop_last(), existential))
            };
            next_observation(previous, existential, found, closure, policy)
        }
    }

    spec fn coverage(rows: Seq<(bool, ClosureState, UnknownGate)>) -> (bool, bool, bool)
        decreases rows.len(),
    {
        if rows.len() == 0 { (false, true, false) } else {
            let (found, closure, policy) = rows.last();
            let (seen, complete, strict) = coverage(rows.drop_last());
            (seen || found, complete && spec_closed(closure), strict || policy == UnknownGate::Refuse)
        }
    }

    spec fn folded_gate(rows: Seq<(bool, ClosureState, UnknownGate)>, existential: bool) -> LawGate {
        let (verdict, policy) = fold_observations(rows, existential);
        spec_gate(verdict, policy)
    }

    #[verifier::verify]
    proof fn folded_law_requires_sufficient_evidence(rows: Seq<(bool, ClosureState, UnknownGate)>, existential: bool)
        ensures
            (fold_observations(rows, existential).0 == TriVal::True) <==>
                (if existential { coverage(rows).0 } else { !coverage(rows).0 && coverage(rows).1 }),
            (fold_observations(rows, existential).0 == TriVal::False) <==>
                (if existential { !coverage(rows).0 && coverage(rows).1 } else { coverage(rows).0 }),
            (fold_observations(rows, existential).0 == TriVal::Unknown) <==>
                (!coverage(rows).0 && !coverage(rows).1),
            (fold_observations(rows, existential).1 == UnknownGate::Refuse) <==> coverage(rows).2,
            (folded_gate(rows, existential) == LawGate::Admit) <==>
                (if existential { coverage(rows).0 } else { !coverage(rows).0 && coverage(rows).1 }),
            (folded_gate(rows, existential) == LawGate::EvidenceMissing) <==>
                (!coverage(rows).0 && !coverage(rows).1 && coverage(rows).2),
            (folded_gate(rows, existential) == LawGate::NeedsApproval) <==>
                (!coverage(rows).0 && !coverage(rows).1 && !coverage(rows).2),
        decreases rows.len(),
    {
        if rows.len() != 0 {
            folded_law_requires_sufficient_evidence(rows.drop_last(), existential);
        }
    }

    #[verifier::verify]
    proof fn kleene_monotone_in_information(a1: TriVal, a2: TriVal, b1: TriVal, b2: TriVal)
        requires
            info_leq(a1, a2),
            info_leq(b1, b2),
        ensures
            info_leq(spec_not(a1), spec_not(a2)),
            info_leq(spec_and(a1, b1), spec_and(a2, b2)),
            info_leq(spec_or(a1, b1), spec_or(a2, b2)),
            spec_and(a1, b1) == TriVal::True ==> spec_and(a2, b2) == TriVal::True,
            spec_and(a1, b1) == TriVal::False ==> spec_and(a2, b2) == TriVal::False,
            spec_or(a1, b1) == TriVal::True ==> spec_or(a2, b2) == TriVal::True,
            spec_or(a1, b1) == TriVal::False ==> spec_or(a2, b2) == TriVal::False,
    {}

    #[verifier::verify]
    proof fn quantifiers_monotone_in_observation(
        found_before: bool,
        before: ClosureState,
        found_after: bool,
        after: ClosureState,
    )
        requires
            observation_grows(found_before, before, found_after, after),
        ensures
            info_leq(spec_exists(found_before, before), spec_exists(found_after, after)),
            info_leq(spec_forall(found_before, before), spec_forall(found_after, after)),
            !spec_closed(before) ==> spec_exists(found_before, before) != TriVal::False,
            !spec_closed(before) ==> spec_forall(found_before, before) != TriVal::True,
    {}

    #[verifier::verify]
    proof fn unknown_never_admits(verdict: TriVal, policy: UnknownGate)
        ensures
            (spec_gate(verdict, policy) == LawGate::Admit) <==> (verdict == TriVal::True),
            verdict == TriVal::Unknown ==> spec_gate(verdict, policy) != LawGate::Admit,
    {}

    spec fn spec_admits_integrity(result: Option<bool>) -> bool { result == Some(true) }

    spec fn all_records_valid<K, V>(store: Map<K, V>, holds: spec_fn(K, V) -> bool) -> bool {
        forall|k: K| #[trigger] store.dom().contains(k) ==> holds(k, store[k])
    }

    spec fn decision_admitted<K, V>(decision: RecordDecision<K, V>) -> bool {
        match decision {
            RecordDecision::Put(_, _, result) => spec_admits_integrity(result),
            RecordDecision::Delete(_) => true,
        }
    }

    spec fn evaluation_sound<K, V>(decision: RecordDecision<K, V>, holds: spec_fn(K, V) -> bool) -> bool {
        match decision {
            RecordDecision::Put(k, v, result) => result == Some(true) ==> holds(k, v),
            RecordDecision::Delete(_) => true,
        }
    }

    spec fn decisions_sound<K, V>(decisions: Seq<RecordDecision<K, V>>, holds: spec_fn(K, V) -> bool) -> bool {
        forall|i: int| 0 <= i < decisions.len() ==> evaluation_sound(#[trigger] decisions[i], holds)
    }

    spec fn all_admitted<K, V>(decisions: Seq<RecordDecision<K, V>>) -> bool {
        forall|i: int| 0 <= i < decisions.len() ==> decision_admitted(#[trigger] decisions[i])
    }

    spec fn apply_record_decision<K, V>(store: Map<K, V>, decision: RecordDecision<K, V>) -> Map<K, V> {
        match decision {
            RecordDecision::Put(k, v, _) => store.insert(k, v),
            RecordDecision::Delete(k) => store.remove(k),
        }
    }

    spec fn apply_record_decisions<K, V>(initial: Map<K, V>, decisions: Seq<RecordDecision<K, V>>) -> Map<K, V>
        decreases decisions.len(),
    {
        if decisions.len() == 0 { initial } else {
            apply_record_decision(apply_record_decisions(initial, decisions.drop_last()), decisions.last())
        }
    }

    spec fn commit_record_decisions<K, V>(
        initial: Map<K, V>, decisions: Seq<RecordDecision<K, V>>, publish: bool,
    ) -> Map<K, V> {
        if publish && all_admitted(decisions) { apply_record_decisions(initial, decisions) } else { initial }
    }

    #[verifier::verify]
    proof fn step_preserves_record_invariants<K, V>(
        store: Map<K, V>, decision: RecordDecision<K, V>, holds: spec_fn(K, V) -> bool,
    )
        requires
            all_records_valid(store, holds),
            evaluation_sound(decision, holds),
            decision_admitted(decision),
        ensures
            all_records_valid(apply_record_decision(store, decision), holds),
    {
        let next = apply_record_decision(store, decision);
        match decision {
            RecordDecision::Put(key, value, _) => {
                assert forall|k: K| #[trigger] next.dom().contains(k) implies holds(k, next[k]) by {
                    if k == key { assert(next[k] == value); }
                    else { assert(store.dom().contains(k) && next[k] == store[k]); }
                };
            }
            RecordDecision::Delete(key) => {
                assert forall|k: K| #[trigger] next.dom().contains(k) implies holds(k, next[k]) by {
                    assert(k != key && store.dom().contains(k) && next[k] == store[k]);
                };
            }
        }
    }

    #[verifier::verify]
    proof fn decisions_preserve_record_invariants<K, V>(
        initial: Map<K, V>, decisions: Seq<RecordDecision<K, V>>, publish: bool, holds: spec_fn(K, V) -> bool,
    )
        requires
            all_records_valid(initial, holds),
            decisions_sound(decisions, holds),
        ensures
            all_records_valid(commit_record_decisions(initial, decisions, publish), holds),
            (publish && all_admitted(decisions)) ==> commit_record_decisions(initial, decisions, publish) == apply_record_decisions(initial, decisions),
            (!publish || !all_admitted(decisions)) ==> commit_record_decisions(initial, decisions, publish) == initial,
        decreases decisions.len(),
    {
        if publish && all_admitted(decisions) && decisions.len() != 0 {
            let prefix = decisions.drop_last();
            assert forall|i: int| 0 <= i < prefix.len() implies evaluation_sound(#[trigger] prefix[i], holds) by {
                assert(prefix[i] == decisions[i]);
            };
            assert forall|i: int| 0 <= i < prefix.len() implies decision_admitted(#[trigger] prefix[i]) by {
                assert(prefix[i] == decisions[i]);
            };
            decisions_preserve_record_invariants(initial, prefix, true, holds);
            let last_idx: int = decisions.len() - 1;
            assert(decisions[last_idx] == decisions.last());
            step_preserves_record_invariants(apply_record_decisions(initial, prefix), decisions.last(), holds);
        }
    }

    #[verifier::verify]
    proof fn one_rejected_row_refuses_the_batch<K, V>(
        initial: Map<K, V>, decisions: Seq<RecordDecision<K, V>>, index: int, publish: bool,
    )
        requires
            0 <= index < decisions.len(),
            !decision_admitted(decisions[index]),
        ensures
            commit_record_decisions(initial, decisions, publish) == initial,
    {
        assert(!all_admitted(decisions));
    }
}

#[must_use]
#[cfg_attr(verus_keep_ghost, verus_spec(r => ensures r == spec_not(a)))]
pub(crate) const fn kleene_not(a: TriVal) -> TriVal {
    match a {
        TriVal::False => TriVal::True,
        TriVal::Unknown => TriVal::Unknown,
        TriVal::True => TriVal::False,
    }
}

#[must_use]
#[cfg_attr(verus_keep_ghost, verus_spec(r => ensures r == spec_and(a, b)))]
pub(crate) const fn kleene_and(a: TriVal, b: TriVal) -> TriVal {
    match a {
        TriVal::False => TriVal::False,
        TriVal::True => b,
        TriVal::Unknown => match b {
            TriVal::False => TriVal::False,
            TriVal::Unknown | TriVal::True => TriVal::Unknown,
        },
    }
}

#[must_use]
#[cfg_attr(verus_keep_ghost, verus_spec(r => ensures r == spec_or(a, b)))]
pub(crate) const fn kleene_or(a: TriVal, b: TriVal) -> TriVal {
    match a {
        TriVal::True => TriVal::True,
        TriVal::False => b,
        TriVal::Unknown => match b {
            TriVal::True => TriVal::True,
            TriVal::Unknown | TriVal::False => TriVal::Unknown,
        },
    }
}

#[must_use]
#[allow(
    clippy::match_like_matches_macro,
    reason = "explicit exhaustive match preserves exhaustiveness and Verus parity"
)]
#[cfg_attr(verus_keep_ghost, verus_spec(r => ensures r == spec_closed(closure)))]
pub(crate) const fn slice_complete(closure: ClosureState) -> bool {
    match closure {
        ClosureState::Closed => true,
        ClosureState::Open | ClosureState::Stale | ClosureState::Redacted => false,
    }
}

#[must_use]
#[cfg_attr(verus_keep_ghost, verus_spec(r => ensures r == spec_exists(has_witness, closure)))]
pub(crate) const fn eval_exists(has_witness: bool, closure: ClosureState) -> TriVal {
    if has_witness {
        TriVal::True
    } else if slice_complete(closure) {
        TriVal::False
    } else {
        TriVal::Unknown
    }
}

#[must_use]
#[cfg_attr(verus_keep_ghost, verus_spec(r => ensures
    r == spec_forall(has_counterexample, closure),
))]
pub(crate) const fn eval_forall(has_counterexample: bool, closure: ClosureState) -> TriVal {
    if has_counterexample {
        TriVal::False
    } else if slice_complete(closure) {
        TriVal::True
    } else {
        TriVal::Unknown
    }
}

#[must_use]
#[cfg_attr(verus_keep_ghost, verus_spec(r => ensures
    r == next_observation(previous, existential, found, closure, policy),
))]
pub(crate) const fn accumulate_observation(
    previous: Option<(TriVal, UnknownGate)>,
    existential: bool,
    found: bool,
    closure: ClosureState,
    policy: UnknownGate,
) -> (TriVal, UnknownGate) {
    let (prior, held) = match previous {
        Some(pair) => pair,
        None => (
            if existential {
                TriVal::False
            } else {
                TriVal::True
            },
            UnknownGate::RequireApproval,
        ),
    };
    let verdict = if existential {
        kleene_or(prior, eval_exists(found, closure))
    } else {
        kleene_and(prior, eval_forall(found, closure))
    };
    let effective = match held {
        UnknownGate::Refuse => UnknownGate::Refuse,
        UnknownGate::RequireApproval => policy,
    };
    (verdict, effective)
}

#[must_use]
#[cfg_attr(verus_keep_ghost, verus_spec(r => ensures
    r == spec_watermark(watermark_ms, now_ms, max_lag_ms, filter_matches),
    spec_closed(r) <==> (filter_matches && fresh(watermark_ms, now_ms, max_lag_ms)),
    filter_matches && now_ms < watermark_ms ==> r == ClosureState::Stale,
))]
pub(crate) const fn check_watermark(
    watermark_ms: u64,
    now_ms: u64,
    max_lag_ms: u64,
    filter_matches: bool,
) -> ClosureState {
    if !filter_matches {
        return ClosureState::Open;
    }
    match now_ms.checked_sub(watermark_ms) {
        Some(lag) if lag <= max_lag_ms => ClosureState::Closed,
        Some(_) | None => ClosureState::Stale,
    }
}

#[must_use]
#[cfg_attr(verus_keep_ghost, verus_spec(r => ensures
    r == spec_gate(verdict, policy),
    (r == LawGate::Admit) <==> (verdict == TriVal::True),
))]
pub(crate) const fn gate_write_law(verdict: TriVal, policy: UnknownGate) -> LawGate {
    match verdict {
        TriVal::True => LawGate::Admit,
        TriVal::False => LawGate::Violated,
        TriVal::Unknown => match policy {
            UnknownGate::Refuse => LawGate::EvidenceMissing,
            UnknownGate::RequireApproval => LawGate::NeedsApproval,
        },
    }
}

#[must_use]
#[cfg_attr(verus_keep_ghost, verus_spec(r => ensures
    r == spec_admits_integrity(result),
    r <==> (result == Some(true)),
    result == None ==> !r,
    result == Some(false) ==> !r,
))]
pub(crate) const fn admits_integrity(result: Option<bool>) -> bool {
    matches!(result, Some(true))
}
