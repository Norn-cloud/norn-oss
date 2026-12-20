pub use norn_ir::v2::closure::{KleeneVal, QueryClosurePolicy, UnknownPolicy, UnknownReason};

use super::v2_lcwa_core::{self as lcwa, ClosureState, LawGate, TriVal, UnknownGate};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AggregateResult {
    Exact(i128),
    KnownOnly { value: i128, reason: UnknownReason },
    Unknown(UnknownReason),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LawAdmission {
    Admit,
    Violated,
    EvidenceMissing(UnknownReason),
    NeedsApproval(UnknownReason),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SliceCoverage {
    Native,
    Declared {
        watermark_ms: u64,
        max_lag_ms: u64,
        filter_matches: bool,
    },
    Partial,
    OpenProperty,
    Redacted,
}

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

pub trait Kleene: Sized {
    #[must_use]
    fn kleene_not(self) -> Self;
    #[must_use]
    fn kleene_and(self, other: Self) -> Self;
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

#[must_use]
pub const fn eval_exists_slice(has_witness: bool, closure: SliceClosure) -> KleeneVal {
    lift(
        lcwa::eval_exists(has_witness, closure.state()),
        closure.reason(),
    )
}

#[must_use]
pub const fn eval_forall_slice(has_counterexample: bool, closure: SliceClosure) -> KleeneVal {
    lift(
        lcwa::eval_forall(has_counterexample, closure.state()),
        closure.reason(),
    )
}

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
        AggregateResult as Agg, QueryClosurePolicy as QueryClosure, SliceClosure::Open,
        SliceCoverage as Cov, UnknownReason, eval_aggregate_slice as aggregate,
    };
    use norn_testkit::hegel::{Hegel, Settings, generators as gs};
    const S: UnknownReason = UnknownReason::StaleWatermark;
    const CLOSED: super::SliceClosure = super::SliceClosure::Closed;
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
}
