//! Local closed-world assumption (LCWA) over typed slices.
//!
//! Native Norn-owned slices are closed by construction. A federated slice is
//! closed only inside its declared filter and while its watermark is fresher
//! than its declared lag; otherwise absence is `Unknown` with a reason, never
//! `false` or `0`. Every truth and gate decision is made by the verified
//! `v2_lcwa_core`; this module only carries reasons and values.

use super::v2_lcwa_core::{self as lcwa, ClosureState, LawGate, TriVal, UnknownGate};

/// Why a slice cannot decide absence.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum UnknownReason {
    /// The rows lie outside the source's declared complete scope.
    IncompleteScope,
    /// The source's completeness watermark is older than its allowed lag.
    StaleWatermark,
    /// The property or link is declared open: absence means unobserved.
    OpenProperty,
    /// Part of the slice is redacted from the evaluator.
    RedactedSlice,
}

/// A three-valued Kleene outcome carrying why it is unknown.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TriOutcome {
    KnownTrue,
    KnownFalse,
    Unknown(UnknownReason),
}

/// How a question treats an open slice.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum QueryClosure {
    /// An open slice makes negations, universals and aggregates `Unknown`.
    #[default]
    Strict,
    /// An open slice answers over the observed rows, stamped with its reason.
    KnownOnly,
}

/// An aggregate (`COUNT`, `SUM`) over a slice.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AggregateResult {
    Exact(i128),
    KnownOnly { value: i128, reason: UnknownReason },
    Unknown(UnknownReason),
}

/// What a write law does with an `Unknown` verdict.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum OnUnknown {
    #[default]
    Refuse,
    RequireApproval,
}

/// A write law's fail-closed admission.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LawAdmission {
    Admit,
    Violated,
    EvidenceMissing(UnknownReason),
    NeedsApproval(UnknownReason),
}

/// The declared completeness of the rows a question or law reads.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SliceCoverage {
    /// Norn-owned rows whose sole writer is the cell.
    Native,
    /// A connector's `completeFor` envelope.
    Declared {
        watermark_ms: u64,
        max_lag_ms: u64,
        filter_matches: bool,
    },
    /// A connector declared `coverage: "partial"` or no envelope.
    Partial,
    /// An `open` property or link.
    OpenProperty,
    /// A slice with redacted rows.
    Redacted,
}

/// Whether a slice decides absence, and why not.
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

impl TriOutcome {
    const fn value(self) -> TriVal {
        match self {
            Self::KnownTrue => TriVal::True,
            Self::KnownFalse => TriVal::False,
            Self::Unknown(_) => TriVal::Unknown,
        }
    }

    const fn first_reason(self, other: Self) -> UnknownReason {
        match (self, other) {
            (Self::Unknown(reason), _)
            | (Self::KnownTrue | Self::KnownFalse, Self::Unknown(reason)) => reason,
            (Self::KnownTrue | Self::KnownFalse, Self::KnownTrue | Self::KnownFalse) => {
                UnknownReason::IncompleteScope
            }
        }
    }

    const fn lift(value: TriVal, reason: UnknownReason) -> Self {
        match value {
            TriVal::True => Self::KnownTrue,
            TriVal::False => Self::KnownFalse,
            TriVal::Unknown => Self::Unknown(reason),
        }
    }

    /// Strong Kleene negation.
    #[must_use]
    pub const fn kleene_not(self) -> Self {
        Self::lift(lcwa::kleene_not(self.value()), self.first_reason(self))
    }

    /// Strong Kleene conjunction; an unknown result keeps the first reason.
    #[must_use]
    pub const fn kleene_and(self, other: Self) -> Self {
        Self::lift(
            lcwa::kleene_and(self.value(), other.value()),
            self.first_reason(other),
        )
    }

    /// Strong Kleene disjunction; an unknown result keeps the first reason.
    #[must_use]
    pub const fn kleene_or(self, other: Self) -> Self {
        Self::lift(
            lcwa::kleene_or(self.value(), other.value()),
            self.first_reason(other),
        )
    }
}

/// The closure of a slice with `coverage` at the explicit instant `now_ms`.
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

/// `exists x: P(x)` over a slice in which a witness was or was not observed.
#[must_use]
pub const fn eval_exists_slice(has_witness: bool, closure: SliceClosure) -> TriOutcome {
    TriOutcome::lift(
        lcwa::eval_exists(has_witness, closure.state()),
        closure.reason(),
    )
}

/// `forall x: P(x)` over a slice in which a counterexample was or was not observed.
#[must_use]
pub const fn eval_forall_slice(has_counterexample: bool, closure: SliceClosure) -> TriOutcome {
    TriOutcome::lift(
        lcwa::eval_forall(has_counterexample, closure.state()),
        closure.reason(),
    )
}

/// An aggregate whose value over the observed rows is `observed`.
#[must_use]
pub const fn eval_aggregate_slice(
    observed: i128,
    closure: SliceClosure,
    mode: QueryClosure,
) -> AggregateResult {
    if lcwa::slice_complete(closure.state()) {
        return AggregateResult::Exact(observed);
    }
    match mode {
        QueryClosure::Strict => AggregateResult::Unknown(closure.reason()),
        QueryClosure::KnownOnly => AggregateResult::KnownOnly {
            value: observed,
            reason: closure.reason(),
        },
    }
}

/// Admit a write law's `verdict`: only `KnownTrue` admits.
#[must_use]
pub const fn admit_write_law(verdict: TriOutcome, policy: OnUnknown) -> LawAdmission {
    let gate = match policy {
        OnUnknown::Refuse => UnknownGate::Refuse,
        OnUnknown::RequireApproval => UnknownGate::RequireApproval,
    };
    let reason = verdict.first_reason(verdict);
    match lcwa::gate_write_law(verdict.value(), gate) {
        LawGate::Admit => LawAdmission::Admit,
        LawGate::Violated => LawAdmission::Violated,
        LawGate::EvidenceMissing => LawAdmission::EvidenceMissing(reason),
        LawGate::NeedsApproval => LawAdmission::NeedsApproval(reason),
    }
}

#[cfg(test)]
mod tests {
    use norn_testkit::proptest::prelude::{any, prop_assert_eq, proptest};

    use super::UnknownReason::{IncompleteScope as I, OpenProperty, RedactedSlice as R};
    use super::{AggregateResult as Agg, LawAdmission as Law, OnUnknown, QueryClosure};
    use super::{SliceClosure::Open, SliceCoverage as Cov, TriOutcome, UnknownReason};
    use super::{admit_write_law as admit, eval_aggregate_slice as aggregate};
    use super::{eval_exists_slice as exists, eval_forall_slice as forall};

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
        for (a, not_a, and_row, or_row) in [
            (F, T, [F, F, F], [F, U, T]),
            (U, U, [F, U, U], [U, U, T]),
            (T, F, [F, U, T], [T, T, T]),
        ] {
            assert_eq!(a.kleene_not(), not_a);
            for (b, (and, or)) in [F, U, T].into_iter().zip(and_row.into_iter().zip(or_row)) {
                assert_eq!((a.kleene_and(b), a.kleene_or(b)), (and, or), "{a:?} {b:?}");
            }
        }
        for (a1, b1) in ALL.into_iter().flat_map(|a| ALL.map(|b| (a, b))) {
            for (a2, b2) in ALL.into_iter().flat_map(|a| ALL.map(|b| (a, b))) {
                if info_leq(a1, a2) && info_leq(b1, b2) {
                    assert!(info_leq(a1.kleene_not(), a2.kleene_not()));
                    assert!(info_leq(a1.kleene_and(b1), a2.kleene_and(b2)));
                    assert!(info_leq(a1.kleene_or(b1), a2.kleene_or(b2)));
                }
            }
        }
    }

    #[test]
    fn quantifiers_decide_absence_only_on_closed_slices_and_grow_monotonically() {
        let rows = [
            (false, Open(S), U, U),
            (true, Open(S), T, F),
            (false, CLOSED, F, T),
            (true, CLOSED, T, F),
        ];
        for (found, closure, exists_is, forall_is) in rows {
            let decided = (exists(found, closure), forall(found, closure));
            assert_eq!(decided, (exists_is, forall_is), "{found} {closure:?}");
        }
        for (f1, c1, ..) in rows {
            for (f2, c2, ..) in rows {
                if (!f1 || f2) && (c1 != CLOSED || (c2 == CLOSED && f1 == f2)) {
                    assert!(info_leq(exists(f1, c1), exists(f2, c2)));
                    assert!(info_leq(forall(f1, c1), forall(f2, c2)));
                }
            }
        }
    }

    #[test]
    fn coverage_closes_only_native_or_fresh_matching_envelopes() {
        let defaults = (QueryClosure::default(), OnUnknown::default());
        assert_eq!(defaults, (QueryClosure::Strict, OnUnknown::Refuse));
        let declared = |watermark_ms, max_lag_ms, filter_matches| Cov::Declared {
            watermark_ms,
            max_lag_ms,
            filter_matches,
        };
        for (coverage, now_ms, expected) in [
            (Cov::Native, 0, CLOSED),
            (declared(100, 0, true), 100, CLOSED),
            (declared(0, u64::MAX, true), u64::MAX, CLOSED),
            (declared(100, 0, true), 101, Open(S)),
            (declared(100, u64::MAX, true), 99, Open(S)),
            (declared(100, 5, false), 100, Open(I)),
            (Cov::Partial, 0, Open(I)),
            (Cov::OpenProperty, 0, Open(OpenProperty)),
            (Cov::Redacted, 0, Open(R)),
        ] {
            let closure = super::evaluate_slice_closure(coverage, now_ms);
            assert_eq!(closure, expected, "{coverage:?}");
        }
    }

    proptest! {
        #[test]
        fn watermark_closes_iff_filter_matches_and_lag_is_within_bound(
            watermark_ms in any::<u64>(), delta in -64_i64..64,
            max_lag_ms in 0_u64..64, filter in any::<bool>(),
        ) {
            let now_ms = watermark_ms.checked_add_signed(delta).unwrap_or(watermark_ms);
            let fresh = now_ms.checked_sub(watermark_ms).is_some_and(|lag| lag <= max_lag_ms);
            let coverage = Cov::Declared { watermark_ms, max_lag_ms, filter_matches: filter };
            let expected = if filter && fresh { CLOSED } else { Open(if filter { S } else { I }) };
            prop_assert_eq!(super::evaluate_slice_closure(coverage, now_ms), expected);
        }

        #[test]
        fn aggregates_are_exact_only_when_closed(value in any::<i128>()) {
            for (closure, strict, known_only) in [
                (CLOSED, Agg::Exact(value), Agg::Exact(value)),
                (Open(S), Agg::Unknown(S), Agg::KnownOnly { value, reason: S }),
                (Open(R), Agg::Unknown(R), Agg::KnownOnly { value, reason: R }),
            ] {
                prop_assert_eq!(aggregate(value, closure, QueryClosure::Strict), strict);
                prop_assert_eq!(aggregate(value, closure, QueryClosure::KnownOnly), known_only);
            }
        }
    }

    #[test]
    fn write_laws_admit_only_known_true() {
        for (verdict, refuse, approve) in [
            (T, Law::Admit, Law::Admit),
            (F, Law::Violated, Law::Violated),
            (U, Law::EvidenceMissing(S), Law::NeedsApproval(S)),
            (ALL[3], Law::EvidenceMissing(R), Law::NeedsApproval(R)),
        ] {
            let gated = (
                admit(verdict, OnUnknown::Refuse),
                admit(verdict, OnUnknown::RequireApproval),
            );
            assert_eq!(gated, (refuse, approve), "{verdict:?}");
        }
    }
}
