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
    ClaimFault, ConformanceVerdict, FairnessMode, FieldDomain, FieldValue, LawSpec, LifecycleModel,
    McConfig, McError, McModel, McOutcome, ObservedStep, PreparedModel, Property, Update,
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
fn undeclared_transition_destination_is_invalid() {
    let item = fixtures::obj("test.Job", "one");
    let mut model = McModel::default();
    let edges = fixtures::edges(&[("finish", &["open"], "unknown")]);
    model.types.insert(
        item.object_type.clone(),
        fixtures::ty(
            norn_ir::ConsumptionMode::Unrestricted,
            Some(fixtures::lifecycle("open", &[], &edges)),
            &[(
                "status",
                fixtures::states(&["open"]),
                fixtures::enumv("open"),
            )],
        ),
    );
    model
        .initial
        .insert(item, std::collections::BTreeMap::new());
    assert!(matches!(
        PreparedModel::new(&model),
        Err(McError::Invalid(detail)) if detail == "transition finish targets undeclared test.Job.status value unknown"
    ));
}

fn swap() -> McModel {
    let cell = fixtures::obj("test.Pair", "one");
    let domain = FieldDomain::Int {
        lo: i64::MIN,
        hi: i64::MAX,
    };
    let mut model = McModel::default();
    model.types.insert(
        cell.object_type.clone(),
        fixtures::ty(
            norn_ir::ConsumptionMode::Unrestricted,
            None,
            &[
                ("left", domain.clone(), FieldValue::Int(i64::MIN)),
                ("right", domain, FieldValue::Int(i64::MAX)),
            ],
        ),
    );
    model
        .initial
        .insert(cell.clone(), std::collections::BTreeMap::new());
    let mut step = fixtures::action("swap", &[("pair", &cell)]);
    step.writes = vec![
        fixtures::set("pair", "left", fixtures::copied("pair", "right")),
        fixtures::set("pair", "right", fixtures::copied("pair", "left")),
    ];
    model.actions.push(step);
    model.laws.push(LawSpec::Conservation {
        name: "conserved".into(),
        terms: vec![
            (cell.clone(), fixtures::prop("left")),
            (cell, fixtures::prop("right")),
        ],
        total: -1,
    });
    model
}

#[test]
fn replay_checks_layout_and_preserves_domain_refusals() -> Result<(), Box<dyn std::error::Error>> {
    let mut model = swap();
    let write = model
        .actions
        .first_mut()
        .and_then(|action| action.writes.first_mut())
        .ok_or("missing swap write")?;
    write.update = Update::Set(FieldValue::Bool(true));
    let mut unseeded = model.clone();
    unseeded.initial.clear();
    let prepared = PreparedModel::new(&unseeded)?;
    for por in [false, true] {
        let McOutcome::Violation(mut trace) = prepared
            .check_initial(&model.initial, &config(FairnessMode::None, por), false)?
            .outcome
        else {
            return Err("expected domain refusal".into());
        };
        assert!(matches!(trace.violated_property, Property::Domain { .. }));
        assert_eq!(trace.steps.len(), 1);
        assert!(trace.steps.first().is_some_and(|step| step.after.is_none()));
        replay(&model, &trace)?;
        prepared.replay_trace(&trace)?;
        let instance = trace
            .initial
            .objects
            .values_mut()
            .flat_map(|objects| objects.values_mut())
            .next()
            .ok_or("missing pair")?;
        instance.clock = 1;
        assert!(
            matches!(prepared.replay_trace(&trace), Err(McError::Invalid(detail)) if detail.contains("outside its state layout"))
        );
    }
    Ok(())
}

#[test]
fn packed_swap_reads_the_old_state() {
    let model = swap();
    let report = check(&model, &config(FairnessMode::None, false)).unwrap();
    assert_eq!(
        report.outcome,
        McOutcome::VerifiedBounded {
            states_explored: 2,
            max_depth: 1,
        },
        "a write read an earlier write of the same step"
    );
    let cell = fixtures::obj("test.Pair", "one");
    let mut initial = norn_mc::McState::default();
    let mut swapped = norn_mc::McState::default();
    initial
        .objects
        .entry(cell.object_type.clone())
        .or_default()
        .insert(
            cell.object_id.clone(),
            norn_mc::Instance {
                claim: norn_mc::ClaimStatus::Live,
                clock: 0,
                fields: std::collections::BTreeMap::from([
                    (fixtures::prop("left"), FieldValue::Int(i64::MIN)),
                    (fixtures::prop("right"), FieldValue::Int(i64::MAX)),
                ]),
            },
        );
    swapped
        .objects
        .entry(cell.object_type.clone())
        .or_default()
        .insert(
            cell.object_id.clone(),
            norn_mc::Instance {
                claim: norn_mc::ClaimStatus::Live,
                clock: 0,
                fields: std::collections::BTreeMap::from([
                    (fixtures::prop("left"), FieldValue::Int(i64::MAX)),
                    (fixtures::prop("right"), FieldValue::Int(i64::MIN)),
                ]),
            },
        );
    let trace = norn_mc::CounterexampleTrace {
        kind: ViolationKind::Safety,
        violated_property: Property::Law {
            name: "conserved".into(),
        },
        initial,
        steps: vec![norn_mc::TraceStep {
            label: norn_mc::StepLabel::Action {
                name: "swap".into(),
            },
            claim_delta: norn_ir::v2::claims::ClaimDelta::default(),
            released: std::collections::BTreeSet::new(),
            after: Some(swapped),
        }],
        lasso_start: None,
    };
    replay(&model, &trace).unwrap();
}

#[test]
fn packed_budget_keeps_the_frontier() {
    let outcome = |max_states| {
        let limits = McConfig {
            max_states,
            ..config(FairnessMode::None, false)
        };
        check(&swap(), &limits).unwrap().outcome
    };
    assert_eq!(
        outcome(1),
        McOutcome::BudgetExceeded {
            states_explored: 1,
            max_states: 1,
        },
        "a frontier state was dropped"
    );
    assert_eq!(outcome(2), outcome(3));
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

#[test]
fn symmetry_canonicalization_and_live_trace_conformance_and_leads_to()
-> Result<(), Box<dyn std::error::Error>> {
    let model = orders(&[("o1", Order::Sound), ("o2", Order::Sound)]);
    let prepared = PreparedModel::new(&model)?;
    let o1 = model
        .initial
        .keys()
        .find(|claim| claim.object_id == "o1")
        .cloned()
        .unwrap();
    let o2 = model
        .initial
        .keys()
        .find(|claim| claim.object_id == "o2")
        .cloned()
        .unwrap();

    let mut s_ab = model.initial.clone();
    s_ab.entry(o1.clone())
        .or_default()
        .insert(norn_ir::PropertyId("units".to_owned()), FieldValue::Int(1));
    s_ab.entry(o2.clone())
        .or_default()
        .insert(norn_ir::PropertyId("units".to_owned()), FieldValue::Int(2));
    let mut s_ba = model.initial.clone();
    s_ba.entry(o1.clone())
        .or_default()
        .insert(norn_ir::PropertyId("units".to_owned()), FieldValue::Int(2));
    s_ba.entry(o2.clone())
        .or_default()
        .insert(norn_ir::PropertyId("units".to_owned()), FieldValue::Int(1));

    let state_ab = prepared.check_production_trace(&s_ab, &[])?;
    assert_eq!(state_ab.verdict, ConformanceVerdict::Conforming);

    let bad_trace = prepared.check_production_trace(
        &model.initial,
        &[ObservedStep {
            action: "nonexistent_action".to_owned(),
            observed_after: None,
        }],
    )?;
    assert!(matches!(
        bad_trace.verdict,
        ConformanceVerdict::UnknownAction { step_index: 0, .. }
    ));

    let single = orders(&[("o1", Order::Sound)]);
    let single_prep = PreparedModel::new(&single)?;
    let first_action = single.actions[0].name.clone();
    let ok_trace = single_prep.check_production_trace(
        &single.initial,
        &[ObservedStep {
            action: first_action,
            observed_after: None,
        }],
    )?;
    assert_eq!(ok_trace.verdict, ConformanceVerdict::Conforming);
    assert_eq!(ok_trace.steps_checked, 1);

    let full_a = check(
        &model,
        &McConfig {
            max_depth: 1,
            max_states: 16,
            enable_por: false,
            fairness: FairnessMode::None,
        },
    )?;
    assert!(matches!(
        full_a.outcome,
        McOutcome::BoundedExhausted { .. } | McOutcome::VerifiedBounded { .. }
    ));
    let mc_s1 = norn_mc::McState {
        objects: std::collections::BTreeMap::from([
            (
                o1.object_type.clone(),
                std::collections::BTreeMap::from([
                    (
                        "o1".to_owned(),
                        norn_mc::Instance {
                            claim: norn_mc::ClaimStatus::Live,
                            clock: 0,
                            fields: std::collections::BTreeMap::from([
                                (
                                    norn_ir::PropertyId("status".to_owned()),
                                    FieldValue::Enum("draft".to_owned()),
                                ),
                                (norn_ir::PropertyId("units".to_owned()), FieldValue::Int(1)),
                            ]),
                        },
                    ),
                    (
                        "o2".to_owned(),
                        norn_mc::Instance {
                            claim: norn_mc::ClaimStatus::Live,
                            clock: 0,
                            fields: std::collections::BTreeMap::from([
                                (
                                    norn_ir::PropertyId("status".to_owned()),
                                    FieldValue::Enum("draft".to_owned()),
                                ),
                                (norn_ir::PropertyId("units".to_owned()), FieldValue::Int(2)),
                            ]),
                        },
                    ),
                ]),
            ),
            (
                model
                    .initial
                    .keys()
                    .find(|c| c.object_type != o1.object_type)
                    .unwrap()
                    .object_type
                    .clone(),
                std::collections::BTreeMap::from([(
                    model
                        .initial
                        .keys()
                        .find(|c| c.object_type != o1.object_type)
                        .unwrap()
                        .object_id
                        .clone(),
                    norn_mc::Instance {
                        claim: norn_mc::ClaimStatus::Live,
                        clock: 0,
                        fields: std::collections::BTreeMap::from([(
                            norn_ir::PropertyId("qty".to_owned()),
                            FieldValue::Int(2),
                        )]),
                    },
                )]),
            ),
        ]),
    };
    let mut mc_s2 = mc_s1.clone();
    mc_s2
        .objects
        .get_mut(&o1.object_type)
        .unwrap()
        .get_mut("o1")
        .unwrap()
        .fields
        .insert(norn_ir::PropertyId("units".to_owned()), FieldValue::Int(2));
    mc_s2
        .objects
        .get_mut(&o1.object_type)
        .unwrap()
        .get_mut("o2")
        .unwrap()
        .fields
        .insert(norn_ir::PropertyId("units".to_owned()), FieldValue::Int(1));
    let ty_name = o1.object_type.0.as_str();
    assert_eq!(
        prepared.canonicalize_symmetry(&[ty_name], &mc_s1)?,
        prepared.canonicalize_symmetry(&[ty_name], &mc_s2)?
    );

    let sw = switch_job(true);
    let sw_prep = PreparedModel::new(&sw)?;
    let job_ref = sw.initial.keys().next().cloned().unwrap();
    let true_prog = fixtures::admit(
        vec![(
            norn_ir::v2::ty::CoreType::Bool,
            norn_ir::v2::core::Op::Const {
                value: norn_ir::v2::core::Literal::Bool(true),
            },
        )],
        &["j"],
    );
    let false_prog = fixtures::admit(
        vec![(
            norn_ir::v2::ty::CoreType::Bool,
            norn_ir::v2::core::Op::Const {
                value: norn_ir::v2::core::Literal::Bool(false),
            },
        )],
        &["j"],
    );
    let bindings = std::collections::BTreeMap::from([("j".to_owned(), job_ref)]);
    let violated = sw_prep.check_leads_to(
        "never_reaches_false",
        &bindings,
        &true_prog,
        &false_prog,
        &config(FairnessMode::None, false),
    )?;
    assert!(!violated.satisfied);
    assert!(violated.counterexample.is_some());
    let satisfied = sw_prep.check_leads_to(
        "trivially_holds",
        &bindings,
        &true_prog,
        &true_prog,
        &config(FairnessMode::None, false),
    )?;
    assert!(satisfied.satisfied);
    Ok(())
}
