#![doc = " Local closed-world assumption (LCWA) over typed slices."]
#![doc = ""]
#![doc = " Native Norn-owned slices are closed by construction. A federated slice is"]
#![doc = " closed only inside its declared filter and while its watermark is fresher"]
#![doc = " than its declared lag; otherwise absence is `Unknown` with a reason, never"]
#![doc = " `false` or `0`. Every truth and gate decision is made by the verified"]
#![doc = " `v2_lcwa_core`; this module only carries reasons and values."]

pub use norn_ir::v2::closure::{KleeneVal, QueryClosurePolicy, UnknownPolicy, UnknownReason};

use super::v2_lcwa_core::{self as lcwa, ClosureState, LawGate, TriVal, UnknownGate};

#[doc = " An aggregate (`COUNT`, `SUM`) over a slice."]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AggregateResult {
    Exact(i128),
    KnownOnly { value: i128, reason: UnknownReason },
    Unknown(UnknownReason),
}

#[doc = " A write law's fail-closed admission."]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LawAdmission {
    Admit,
    Violated,
    EvidenceMissing(UnknownReason),
    NeedsApproval(UnknownReason),
}

#[doc = " The declared completeness of the rows a question or law reads."]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SliceCoverage {
    #[doc = " Norn-owned rows whose sole writer is the cell."]
    Native,
    #[doc = " A connector's `completeFor` envelope."]
    Declared {
        watermark_ms: u64,
        max_lag_ms: u64,
        filter_matches: bool,
    },
    #[doc = " A connector declared `coverage: \"partial\"` or no envelope."]
    Partial,
    #[doc = " An `open` property or link."]
    OpenProperty,
    #[doc = " A slice with redacted rows."]
    Redacted,
}

#[doc = " Whether a slice decides absence, and why not."]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SliceClosure {
    Closed,
    Open(UnknownReason),
}

impl SliceClosure {
    const fn state(self) -> ClosureState {
        match self {
            Self::Closed => ClosureState::Closed,
            Self::Open(UnknownReason::IncompleteScope | UnknownReason::OpenProperty) => {
                ClosureState::Open
            }
            Self::Open(UnknownReason::StaleWatermark) => ClosureState::Stale,
            Self::Open(UnknownReason::RedactedSlice) => ClosureState::Redacted,
        }
    }

    const fn reason(self) -> UnknownReason {
        match self {
            Self::Closed => UnknownReason::IncompleteScope,
            Self::Open(reason) => reason,
        }
    }
}

const fn tri(value: KleeneVal) -> TriVal {
    match value {
        KleeneVal::KnownTrue => TriVal::True,
        KleeneVal::KnownFalse => TriVal::False,
        KleeneVal::Unknown(_) => TriVal::Unknown,
    }
}

const fn first_reason(first: KleeneVal, second: KleeneVal) -> UnknownReason {
    match (first, second) {
        (KleeneVal::Unknown(reason), _)
        | (KleeneVal::KnownTrue | KleeneVal::KnownFalse, KleeneVal::Unknown(reason)) => reason,
        (
            KleeneVal::KnownTrue | KleeneVal::KnownFalse,
            KleeneVal::KnownTrue | KleeneVal::KnownFalse,
        ) => UnknownReason::IncompleteScope,
    }
}

const fn lift(value: TriVal, reason: UnknownReason) -> KleeneVal {
    match value {
        TriVal::True => KleeneVal::KnownTrue,
        TriVal::False => KleeneVal::KnownFalse,
        TriVal::Unknown => KleeneVal::Unknown(reason),
    }
}

#[doc = " Strong Kleene connectives over [`KleeneVal`], decided by the verified"]
#[doc = " core; an unknown result keeps the first operand's reason."]
pub trait Kleene: Sized {
    #[doc = " Strong Kleene negation."]
    #[must_use]
    fn kleene_not(self) -> Self;
    #[doc = " Strong Kleene conjunction."]
    #[must_use]
    fn kleene_and(self, other: Self) -> Self;
    #[doc = " Strong Kleene disjunction."]
    #[must_use]
    fn kleene_or(self, other: Self) -> Self;
}

impl Kleene for KleeneVal {
    fn kleene_not(self) -> Self {
        lift(lcwa::kleene_not(tri(self)), first_reason(self, self))
    }

    fn kleene_and(self, other: Self) -> Self {
        lift(
            lcwa::kleene_and(tri(self), tri(other)),
            first_reason(self, other),
        )
    }

    fn kleene_or(self, other: Self) -> Self {
        lift(
            lcwa::kleene_or(tri(self), tri(other)),
            first_reason(self, other),
        )
    }
}

#[doc = " The closure of a slice with `coverage` at the explicit instant `now_ms`."]
#[must_use]
pub const fn evaluate_slice_closure(coverage: SliceCoverage, now_ms: u64) -> SliceClosure {
    match coverage {
        SliceCoverage::Native => SliceClosure::Closed,
        SliceCoverage::Declared {
            watermark_ms,
            max_lag_ms,
            filter_matches,
        } => match lcwa::check_watermark(watermark_ms, now_ms, max_lag_ms, filter_matches) {
            ClosureState::Closed => SliceClosure::Closed,
            ClosureState::Open => SliceClosure::Open(UnknownReason::IncompleteScope),
            ClosureState::Stale => SliceClosure::Open(UnknownReason::StaleWatermark),
            ClosureState::Redacted => SliceClosure::Open(UnknownReason::RedactedSlice),
        },
        SliceCoverage::Partial => SliceClosure::Open(UnknownReason::IncompleteScope),
        SliceCoverage::OpenProperty => SliceClosure::Open(UnknownReason::OpenProperty),
        SliceCoverage::Redacted => SliceClosure::Open(UnknownReason::RedactedSlice),
    }
}

#[doc = " `exists x: P(x)` over a slice in which a witness was or was not observed."]
#[must_use]
pub const fn eval_exists_slice(has_witness: bool, closure: SliceClosure) -> KleeneVal {
    lift(
        lcwa::eval_exists(has_witness, closure.state()),
        closure.reason(),
    )
}

#[doc = " `forall x: P(x)` over a slice in which a counterexample was or was not observed."]
#[must_use]
pub const fn eval_forall_slice(has_counterexample: bool, closure: SliceClosure) -> KleeneVal {
    lift(
        lcwa::eval_forall(has_counterexample, closure.state()),
        closure.reason(),
    )
}

#[doc = " An aggregate whose value over the observed rows is `observed`."]
#[must_use]
pub const fn eval_aggregate_slice(
    observed: i128,
    closure: SliceClosure,
    mode: QueryClosurePolicy,
) -> AggregateResult {
    if lcwa::slice_complete(closure.state()) {
        return AggregateResult::Exact(observed);
    }
    match mode {
        QueryClosurePolicy::Strict => AggregateResult::Unknown(closure.reason()),
        QueryClosurePolicy::KnownOnly => AggregateResult::KnownOnly {
            value: observed,
            reason: closure.reason(),
        },
    }
}

#[doc = " Admit a write law's `verdict`: only `KnownTrue` admits."]
#[must_use]
pub const fn admit_write_law(verdict: KleeneVal, policy: UnknownPolicy) -> LawAdmission {
    let gate = match policy {
        UnknownPolicy::Refuse => UnknownGate::Refuse,
        UnknownPolicy::RequireApproval => UnknownGate::RequireApproval,
    };
    let reason = first_reason(verdict, verdict);
    match lcwa::gate_write_law(tri(verdict), gate) {
        LawGate::Admit => LawAdmission::Admit,
        LawGate::Violated => LawAdmission::Violated,
        LawGate::EvidenceMissing => LawAdmission::EvidenceMissing(reason),
        LawGate::NeedsApproval => LawAdmission::NeedsApproval(reason),
    }
}

#[cfg(test)]
mod tests {
    use super::UnknownReason::{IncompleteScope as I, OpenProperty, RedactedSlice as R};
    use super::{
        AggregateResult as Agg, Kleene, KleeneVal as TriOutcome, LawAdmission as Law,
        QueryClosurePolicy as QueryClosure, SliceClosure::Open, SliceCoverage as Cov,
        UnknownPolicy as OnUnknown, UnknownReason, admit_write_law as admit,
        eval_aggregate_slice as aggregate, eval_exists_slice as exists,
        eval_forall_slice as forall,
    };
    use norn_testkit::hegel::{Hegel, Settings, generators as gs};
    const S: UnknownReason = UnknownReason::StaleWatermark;
    const T: TriOutcome = TriOutcome::KnownTrue;
    const F: TriOutcome = TriOutcome::KnownFalse;
    const U: TriOutcome = TriOutcome::Unknown(S);
    const ALL: [TriOutcome; 4] = [F, U, T, TriOutcome::Unknown(R)];
    const CLOSED: super::SliceClosure = super::SliceClosure::Closed;
    fn info_leq(a: TriOutcome, b: TriOutcome) -> bool {
        matches!(a, TriOutcome::Unknown(_)) || a == b
    }
    #[test]
    fn kleene_tables_are_strong_k3_and_monotone_in_information() {
        let lattice = [F, U, T];
        Hegel::new(|tc| {
            let [i, j] = [(); 2].map(|()| tc.draw(gs::integers::<usize>().max_value(2)));
            let (a, b) = (lattice[i], lattice[j]);
            assert_eq!(a.kleene_not(), lattice[2_usize.saturating_sub(i)]);
            assert_eq!(
                (a.kleene_and(b), a.kleene_or(b)),
                (lattice[i.min(j)], lattice[i.max(j)])
            );
        })
        .run();
        for (a1, b1) in ALL.into_iter().flat_map(|a| ALL.map(|b| (a, b))) {
            for (a2, b2) in ALL.into_iter().flat_map(|a| ALL.map(|b| (a, b))) {
                if info_leq(a1, a2) && info_leq(b1, b2) {
                    assert!(
                        info_leq(a1.kleene_not(), a2.kleene_not())
                            && info_leq(a1.kleene_and(b1), a2.kleene_and(b2))
                            && info_leq(a1.kleene_or(b1), a2.kleene_or(b2))
                    );
                }
            }
        }
    }
    #[test]
    fn quantifiers_decide_absence_only_on_closed_slices_and_grow_monotonically() {
        let rows = [false, true]
            .into_iter()
            .flat_map(|found| [Open(S), CLOSED].map(|closure| (found, closure)))
            .collect::<Vec<_>>();
        norn_testkit::finite::check_property(rows.iter().copied(), |(found, closure)| {
            let result = if found {
                T
            } else if closure == CLOSED {
                F
            } else {
                U
            };
            assert_eq!(
                (exists(found, closure), forall(found, closure)),
                (result, result.kleene_not())
            );
        });
        for &(f1, c1) in &rows {
            for &(f2, c2) in &rows {
                if (!f1 || f2) && (c1 != CLOSED || (c2 == CLOSED && f1 == f2)) {
                    assert!(
                        info_leq(exists(f1, c1), exists(f2, c2))
                            && info_leq(forall(f1, c1), forall(f2, c2))
                    );
                }
            }
        }
    }
    #[test]
    fn coverage_closes_only_native_or_fresh_matching_envelopes() {
        Hegel::new(|tc| {
            let now = tc.draw(gs::integers::<u64>());
            for (coverage, expected) in [
                (Cov::Native, CLOSED),
                (Cov::Partial, Open(I)),
                (Cov::OpenProperty, Open(OpenProperty)),
                (Cov::Redacted, Open(R)),
            ] {
                assert_eq!(super::evaluate_slice_closure(coverage, now), expected);
            }
        })
        .run();
    }
    fn hegel(test: impl FnMut(norn_testkit::hegel::TestCase)) {
        Hegel::new(test)
            .settings(Settings::new().test_cases(256).database(None))
            .run();
    }
    #[test]
    fn watermark_closes_iff_filter_matches_and_lag_is_within_bound() {
        hegel(|tc| {
            let watermark_ms = tc.draw(gs::integers::<u64>());
            let delta = tc.draw(gs::integers::<i64>().min_value(-64).max_value(63));
            let max_lag_ms = tc.draw(gs::integers::<u64>().max_value(63));
            let filter = tc.draw(gs::booleans());
            let now_ms = watermark_ms
                .checked_add_signed(delta)
                .unwrap_or(watermark_ms);
            let fresh = now_ms
                .checked_sub(watermark_ms)
                .is_some_and(|lag| lag <= max_lag_ms);
            let expected = if filter && fresh {
                CLOSED
            } else {
                Open(if filter { S } else { I })
            };
            assert_eq!(
                super::evaluate_slice_closure(
                    Cov::Declared {
                        watermark_ms,
                        max_lag_ms,
                        filter_matches: filter
                    },
                    now_ms
                ),
                expected
            );
        });
    }
    #[test]
    fn aggregates_are_exact_only_when_closed() {
        hegel(|tc| {
            let value = tc.draw(gs::integers::<i128>());
            for (closure, strict, known_only) in [
                (CLOSED, Agg::Exact(value), Agg::Exact(value)),
                (
                    Open(S),
                    Agg::Unknown(S),
                    Agg::KnownOnly { value, reason: S },
                ),
                (
                    Open(R),
                    Agg::Unknown(R),
                    Agg::KnownOnly { value, reason: R },
                ),
            ] {
                assert_eq!(aggregate(value, closure, QueryClosure::Strict), strict);
                assert_eq!(
                    aggregate(value, closure, QueryClosure::KnownOnly),
                    known_only
                );
            }
        });
    }
    #[test]
    fn write_laws_admit_only_known_true() {
        Hegel::new(|tc| {
            let verdict = match tc.draw(gs::integers::<u8>().max_value(5)) {
                0 => T,
                1 => F,
                2 => TriOutcome::Unknown(I),
                3 => TriOutcome::Unknown(OpenProperty),
                4 => TriOutcome::Unknown(R),
                _ => TriOutcome::Unknown(S),
            };
            let unknown = match verdict {
                TriOutcome::KnownTrue => Some(Law::Admit),
                TriOutcome::KnownFalse => Some(Law::Violated),
                TriOutcome::Unknown(reason) => {
                    assert_eq!(
                        admit(verdict, OnUnknown::Refuse),
                        Law::EvidenceMissing(reason)
                    );
                    assert_eq!(
                        admit(verdict, OnUnknown::RequireApproval),
                        Law::NeedsApproval(reason)
                    );
                    None
                }
            };
            if let Some(expected) = unknown {
                for policy in [OnUnknown::Refuse, OnUnknown::RequireApproval] {
                    assert_eq!(admit(verdict, policy), expected);
                }
            }
        })
        .run();
    }
}
