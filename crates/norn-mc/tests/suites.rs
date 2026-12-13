#[allow(
    clippy::unwrap_used,
    clippy::panic,
    clippy::indexing_slicing,
    reason = "fixtures fail loudly"
)]
mod fixtures;

use crate::fixtures::{Escrow, Order, Payout, config, escrow, orders, payout, switch_job, verdict};
use norn_ir::Lifecycle;
use norn_mc::{
    ClaimFault, FairnessMode, LifecycleModel, McConfig, McModel, McOutcome, Property,
    ViolationKind, check, replay,
};
use serde_json::json;

fn compare(
    model: &McModel,
    fairness: FairnessMode,
) -> Result<Option<(ViolationKind, Property)>, Box<dyn std::error::Error>> {
    let full = check(model, &config(fairness, false))?;
    let reduced = check(model, &config(fairness, true))?;
    let expected = verdict(&full.outcome);
    assert_eq!(verdict(&reduced.outcome), expected);
    for result in [full, reduced] {
        if let McOutcome::Violation(trace) = result.outcome {
            replay(model, &trace)?;
            assert_eq!(
                trace.lasso_start.is_some(),
                trace.kind == ViolationKind::Liveness
            );
            let bytes = serde_json::to_vec(&trace)?;
            assert_eq!(trace, serde_json::from_slice(&bytes)?);
        }
    }
    Ok(expected)
}

#[test]
fn escrow_fault_model_and_reduction_agree() {
    for variant in [
        Escrow::Sound,
        Escrow::Leak,
        Escrow::Overcredit,
        Escrow::DoubleConsume,
        Escrow::ConsumePinned,
        Escrow::Resurrection,
    ] {
        for pair in ["a", "b", "c"] {
            let result = compare(&escrow(&[(pair, variant)]), FairnessMode::None).unwrap();
            let claim = |fault| {
                Some(Property::Claim {
                    fault,
                    claim: fixtures::obj(fixtures::ESCROW, &format!("escrow_{pair}")),
                })
            };
            let expected = match variant {
                Escrow::Sound | Escrow::Disputes => None,
                Escrow::Leak | Escrow::Overcredit => Some(Property::Law {
                    name: format!("conservation_{pair}"),
                }),
                Escrow::DoubleConsume => claim(ClaimFault::DoubleConsume),
                Escrow::ConsumePinned => claim(ClaimFault::ConsumePinned),
                Escrow::Resurrection => claim(ClaimFault::Resurrection),
            };
            assert_eq!(result.map(|(_, property)| property), expected);
        }
    }
}

#[test]
fn order_reduction_and_resource_bounds_agree_with_full_search() {
    for variant in [Order::Sound, Order::DoublePack, Order::DoubleClose] {
        let model = orders(&[("1", Order::Sound), ("2", variant)]);
        let result = compare(&model, FairnessMode::None).unwrap();
        assert_eq!(result.is_none(), variant == Order::Sound);
        let limits = config(FairnessMode::None, false);
        let full = check(&model, &limits).unwrap();
        for max_states in 1..full.stats.states_explored {
            let report = check(
                &model,
                &McConfig {
                    max_states,
                    ..limits
                },
            )
            .unwrap();
            assert!(matches!(report.outcome, McOutcome::BudgetExceeded { .. }));
        }
        if let McOutcome::VerifiedBounded { max_depth, .. } = full.outcome {
            for depth in 1..max_depth {
                let report = check(
                    &model,
                    &McConfig {
                        max_depth: depth,
                        ..limits
                    },
                )
                .unwrap();
                assert!(matches!(report.outcome, McOutcome::BoundedExhausted { .. }));
            }
        }
    }
}

#[test]
fn fair_search_matches_enabledness_model() {
    for fairness in [
        FairnessMode::None,
        FairnessMode::WeakFairness,
        FairnessMode::StrongFairness,
    ] {
        for guarded in [true, false] {
            let starvation = match fairness {
                FairnessMode::None => true,
                FairnessMode::WeakFairness => guarded,
                FairnessMode::StrongFairness => false,
            };
            let model = switch_job(guarded);
            let result = check(&model, &config(fairness, false)).unwrap();
            assert_eq!(verdict(&result.outcome).is_some(), starvation);
            if let McOutcome::Violation(trace) = result.outcome {
                replay(&model, &trace).unwrap();
            }
        }
    }
    for model in [
        payout(Payout::Unbounded, &["p1"]),
        payout(Payout::NoEscalation, &["p1"]),
        escrow(&[("a", Escrow::Disputes)]),
    ] {
        let weak = check(&model, &config(FairnessMode::WeakFairness, false)).unwrap();
        let strong = check(&model, &config(FairnessMode::StrongFairness, false)).unwrap();
        let trace = fixtures::violation(&weak.outcome);
        assert_eq!(trace.kind, ViolationKind::Liveness);
        replay(&model, trace).unwrap();
        assert!(verdict(&strong.outcome).is_none());
    }
    for variant in [Payout::Bounded, Payout::NoEscalation] {
        compare(&payout(variant, &["p1", "p2"]), FairnessMode::None).unwrap();
    }
}

#[test]
fn lifecycle_timer_matches_integer_ceiling() {
    for tick in 0u64..=16 {
        for ms in 0u64..=128 {
            let ir:Lifecycle=serde_json::from_value(json!({"property":"status","initial":["a"],"terminal":["b"],"transitions":[{"id":"go","from":["a"],"to":"b","trigger":{"kind":"timer","millis":ms.to_string()}}]})).unwrap();
            let got =
                LifecycleModel::from_ir(&ir, tick).map(|model| model.transitions[0].timer_ticks);
            let expected =
                (1..=128u32).find(|n| u64::from(*n).saturating_mul(tick) >= ms && tick > 0);
            assert_eq!(got.ok(), expected.map(Some));
        }
    }
}
