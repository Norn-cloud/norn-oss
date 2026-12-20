#[allow(
    clippy::unwrap_used,
    clippy::panic,
    clippy::indexing_slicing,
    reason = "fixtures fail loudly"
)]
#[path = "fixtures.rs"]
mod fixtures;
use self::fixtures::{Escrow, Order, Payout, config, escrow, orders, payout, switch_job, verdict};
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
fn resting_states_still_admit_outgoing_transitions() -> Result<(), Box<dyn std::error::Error>> {
    let ir: Lifecycle = serde_json::from_value(json!({
        "property": "status", "initial": ["active"], "terminal": [],
        "endings": [{"state": "active", "outcome": "resting"}],
        "transitions": fixtures::edges(&[("freeze", &["active"], "locked"), ("restore", &["locked"], "active")]),
    }))?;
    let machine = LifecycleModel::from_ir(&ir, 1000)?;
    assert!(machine.terminal.is_empty());
    assert!(machine.allows_rest("active"));
    assert!(!machine.allows_rest("locked"));
    let item = fixtures::obj("test.Switch", "one");
    let mut model = McModel::default();
    model.types.insert(
        item.object_type.clone(),
        fixtures::ty(
            norn_ir::ConsumptionMode::Unrestricted,
            Some(machine),
            &[(
                "status",
                fixtures::states(&["active", "locked"]),
                fixtures::enumv("active"),
            )],
        ),
    );
    model
        .initial
        .insert(item.clone(), std::collections::BTreeMap::new());
    assert_eq!(compare(&model, FairnessMode::None)?, None);
    model.actions.push(fixtures::fires(
        fixtures::action("freeze", &[("item", &item)]),
        "item",
        "freeze",
    ));
    assert_eq!(
        compare(&model, FairnessMode::None)?,
        Some((ViolationKind::Deadlock, Property::DeadlockFreedom))
    );
    Ok(())
}

#[test]
fn escrow_fault_model_and_reduction_agree() {
    norn_testkit::finite::check_property(Escrow::ALL, |variant| {
        for pair in ["a", "b", "c"] {
            let result = compare(&escrow(&[(pair, variant)]), FairnessMode::None).unwrap();
            let claim = |fault| {
                Some(Property::Claim {
                    fault,
                    claim: fixtures::obj(fixtures::ESCROW, &format!("escrow_{pair}")),
                })
            };
            let expected = match variant {
                Escrow::Disputes => continue,
                Escrow::Sound => None,
                Escrow::Leak | Escrow::Overcredit => Some(Property::Law {
                    name: format!("conservation_{pair}"),
                }),
                Escrow::DoubleConsume => claim(ClaimFault::DoubleConsume),
                Escrow::ConsumePinned => claim(ClaimFault::ConsumePinned),
                Escrow::Resurrection => claim(ClaimFault::Resurrection),
            };
            assert_eq!(result.map(|(_, property)| property), expected);
        }
    });
}

#[test]
fn order_reduction_and_resource_bounds_agree_with_full_search() {
    norn_testkit::finite::check_property(Order::ALL, |variant| {
        let model = orders(&[("1", Order::Sound), ("2", variant)]);
        let result = compare(&model, FairnessMode::None).unwrap();
        assert_eq!(result.is_none(), variant == Order::Sound);
        let limits = config(FairnessMode::None, false);
        let bounded = |max_states, max_depth| {
            let limits = McConfig {
                max_states,
                max_depth,
                ..limits
            };
            check(&model, &limits).unwrap().outcome
        };
        let full = check(&model, &limits).unwrap();
        for max_states in 1..full.stats.states_explored {
            let outcome = bounded(max_states, limits.max_depth);
            assert!(matches!(outcome, McOutcome::BudgetExceeded { .. }));
        }
        if let McOutcome::VerifiedBounded { max_depth, .. } = full.outcome {
            for depth in 1..max_depth {
                let outcome = bounded(limits.max_states, depth);
                assert!(matches!(outcome, McOutcome::BoundedExhausted { .. }));
            }
        }
    });
}

#[test]
fn fair_search_matches_enabledness_model() {
    norn_testkit::finite::check_property(fixtures::fairness::ALL, |fairness| {
        let fair = fairness != FairnessMode::StrongFairness;
        for (model, starves) in [
            (switch_job(true), fair),
            (switch_job(false), fairness == FairnessMode::None),
            (payout(Payout::Unbounded, &["p1"]), fair),
            (payout(Payout::NoEscalation, &["p1"]), fair),
            (escrow(&[("a", Escrow::Disputes)]), fair),
        ] {
            let report = check(&model, &config(fairness, false)).unwrap();
            assert_eq!(verdict(&report.outcome).is_some(), starves);
            if let McOutcome::Violation(trace) = &report.outcome {
                assert_eq!(trace.kind, ViolationKind::Liveness);
                replay(&model, trace).unwrap();
            }
        }
        if fairness == FairnessMode::None {
            for variant in [Payout::Bounded, Payout::NoEscalation] {
                compare(&payout(variant, &["p1", "p2"]), fairness).unwrap();
            }
        }
    });
}

#[test]
fn lifecycle_timer_matches_integer_ceiling() {
    norn_testkit::finite::check_property(0u64..=16, |tick| {
        for ms in 0u64..=128 {
            let ir:Lifecycle=serde_json::from_value(json!({"property":"status","initial":["a"],"terminal":["b"],"transitions":[{"id":"go","from":["a"],"to":"b","trigger":{"kind":"timer","millis":ms.to_string()}}]})).unwrap();
            let got =
                LifecycleModel::from_ir(&ir, tick).map(|model| model.transitions[0].timer_ticks);
            let expected =
                (1..=128u32).find(|n| u64::from(*n).saturating_mul(tick) >= ms && tick > 0);
            assert_eq!(got.ok(), expected.map(Some));
        }
    });
}
