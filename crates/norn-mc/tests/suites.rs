//! `norn-mc` suites: sound workflows, injected safety and liveness bugs,
//! fail-closed bounds, fairness, frames and partial-order reduction
//! equivalence, all table driven.

#[allow(
    clippy::unwrap_used,
    clippy::panic,
    clippy::indexing_slicing,
    reason = "fixtures fail loudly"
)]
mod fixtures;

use std::collections::BTreeSet;

use norn_ir::Lifecycle;
use norn_ir::v2::claims::ClaimDelta;
use norn_ir::v2::core::ReadPath;
use norn_mc::{
    ClaimFault, CounterexampleTrace, FairnessMode, LawSpec, LifecycleModel, McConfig, McError,
    McOutcome, Property, StepLabel, ViolationKind, check, independent, replay,
};
use serde_json::json;

use crate::fixtures::{
    ACCOUNT, ESCROW, Escrow, Order, Payout, act, config, escrow, obj, orders, path, payout, prop,
    slots, switch_job, verdict, violation,
};

#[test]
fn sound_workflows_verify_within_bounds() {
    let rows = [
        (
            "escrow",
            escrow(&[("a", Escrow::Sound)]),
            FairnessMode::None,
        ),
        (
            "disputable escrow",
            escrow(&[("a", Escrow::Disputes)]),
            FairnessMode::StrongFairness,
        ),
        (
            "bounded retries",
            payout(Payout::Bounded, &["p1"]),
            FairnessMode::WeakFairness,
        ),
        (
            "bounded retries unfair",
            payout(Payout::Bounded, &["p1"]),
            FairnessMode::None,
        ),
        (
            "steady switch",
            switch_job(false),
            FairnessMode::WeakFairness,
        ),
        (
            "orders",
            orders(&[("1", Order::Sound), ("2", Order::Sound)]),
            FairnessMode::None,
        ),
    ];
    for (name, model, fairness) in rows {
        let report = check(&model, &config(fairness, false)).unwrap();
        let McOutcome::VerifiedBounded {
            states_explored,
            max_depth,
        } = report.outcome
        else {
            panic!("{name}: {:?}", report.outcome);
        };
        assert_eq!(states_explored, report.stats.states_explored, "{name}");
        assert!(states_explored > 2 && max_depth > 1, "{name}");
    }
}

#[test]
fn injected_conservation_bugs_stop_at_the_violating_step() {
    for (variant, last) in [
        (Escrow::Leak, "release_a"),
        (Escrow::Overcredit, "refund_a"),
    ] {
        let model = escrow(&[("a", variant)]);
        let report = check(&model, &config(FairnessMode::None, false)).unwrap();
        let trace = violation(&report.outcome);
        let law = Property::Law {
            name: "conservation_a".into(),
        };
        assert_eq!(
            (trace.kind, &trace.violated_property),
            (ViolationKind::Safety, &law)
        );
        let labels: Vec<StepLabel> = trace.steps.iter().map(|step| step.label.clone()).collect();
        assert_eq!(labels, [act("open_a"), act(last)], "{variant:?}");
        assert!(trace.steps.iter().all(|step| step.after.is_some()));
        assert_eq!(trace.lasso_start, None);
        replay(&model, trace).unwrap();
    }
}

#[test]
fn injected_claim_bugs_are_refused_steps() {
    let escrow_a = obj(ESCROW, "escrow_a");
    let rows = [
        (
            Escrow::DoubleConsume,
            ClaimFault::DoubleConsume,
            "release_a",
            3,
        ),
        (
            Escrow::ConsumePinned,
            ClaimFault::ConsumePinned,
            "force_a",
            3,
        ),
        (
            Escrow::Resurrection,
            ClaimFault::Resurrection,
            "reopen_a",
            3,
        ),
    ];
    for (variant, fault, refused, length) in rows {
        let model = escrow(&[("a", variant)]);
        let report = check(&model, &config(FairnessMode::None, false)).unwrap();
        let trace = violation(&report.outcome);
        let claim = escrow_a.clone();
        assert_eq!(trace.violated_property, Property::Claim { fault, claim });
        assert_eq!(trace.steps.len(), length, "{variant:?}");
        let last = trace.steps.last().unwrap();
        assert_eq!((&last.label, &last.after), (&act(refused), &None));
        assert_ne!(last.claim_delta, ClaimDelta::default());
        replay(&model, trace).unwrap();
        let wire = serde_json::to_string(trace).unwrap();
        assert_eq!(
            &serde_json::from_str::<CounterexampleTrace>(&wire).unwrap(),
            trace
        );
    }
}

#[test]
fn starvation_lassos_follow_the_fairness_mode() {
    let rows = [
        (
            "retries starve the escalation timer",
            payout(Payout::Unbounded, &["p1"]),
            FairnessMode::WeakFairness,
            true,
        ),
        (
            "missing escalation livelocks",
            payout(Payout::NoEscalation, &["p1"]),
            FairnessMode::WeakFairness,
            true,
        ),
        (
            "missing escalation, no fairness",
            payout(Payout::NoEscalation, &["p1"]),
            FairnessMode::None,
            true,
        ),
        (
            "missing escalation, strong fairness",
            payout(Payout::NoEscalation, &["p1"]),
            FairnessMode::StrongFairness,
            false,
        ),
        (
            "steady switch, no fairness",
            switch_job(false),
            FairnessMode::None,
            true,
        ),
        (
            "steady switch, strong fairness",
            switch_job(false),
            FairnessMode::StrongFairness,
            false,
        ),
        (
            "toggled switch, weak fairness",
            switch_job(true),
            FairnessMode::WeakFairness,
            true,
        ),
        (
            "toggled switch, strong fairness",
            switch_job(true),
            FairnessMode::StrongFairness,
            false,
        ),
        (
            "disputes, weak fairness",
            escrow(&[("a", Escrow::Disputes)]),
            FairnessMode::WeakFairness,
            true,
        ),
    ];
    for (name, model, fairness, starves) in rows {
        let report = check(&model, &config(fairness, false)).unwrap();
        if !starves {
            assert!(
                matches!(report.outcome, McOutcome::VerifiedBounded { .. }),
                "{name}"
            );
            continue;
        }
        let trace = violation(&report.outcome);
        assert_eq!(trace.kind, ViolationKind::Liveness, "{name}");
        assert!(
            matches!(trace.violated_property, Property::Discharge { .. }),
            "{name}"
        );
        let start = trace.lasso_start.expect(name);
        assert!(start < trace.steps.len(), "{name}");
        replay(&model, trace).unwrap();
    }
}

#[test]
fn bounds_fail_closed() {
    let three = [
        ("1", Order::Sound),
        ("2", Order::Sound),
        ("3", Order::Sound),
    ];
    let buggy = [
        ("1", Order::Sound),
        ("2", Order::Sound),
        ("3", Order::DoublePack),
    ];
    let bounded = |max_depth, max_states| McConfig {
        max_depth,
        max_states,
        ..config(FairnessMode::None, false)
    };
    let rows = [
        ("state budget", orders(&three), bounded(64, 20), false),
        (
            "budget before a deep bug",
            orders(&buggy),
            bounded(64, 5),
            false,
        ),
        ("depth bound", orders(&three), bounded(3, 20_000), true),
        (
            "depth bound before a deep bug",
            orders(&buggy),
            bounded(1, 20_000),
            true,
        ),
    ];
    for (name, model, bounds, depth_bound) in rows {
        let report = check(&model, &bounds).unwrap();
        let held = match &report.outcome {
            McOutcome::BudgetExceeded {
                states_explored,
                max_states,
            } => !depth_bound && states_explored <= max_states,
            McOutcome::BoundedExhausted { max_depth, .. } => {
                depth_bound && *max_depth == bounds.max_depth
            }
            McOutcome::VerifiedBounded { .. } | McOutcome::Violation(_) => false,
        };
        assert!(held, "{name}: {:?}", report.outcome);
    }
}

#[test]
fn partial_order_reduction_preserves_verdicts() {
    let sound = [
        ("1", Order::Sound),
        ("2", Order::Sound),
        ("3", Order::Sound),
    ];
    let rows = [
        ("independent orders", orders(&sound), true),
        (
            "orders with a stock bug",
            orders(&[("1", Order::Sound), ("2", Order::DoublePack)]),
            false,
        ),
        (
            "orders with a double close",
            orders(&[("1", Order::Sound), ("2", Order::DoubleClose)]),
            false,
        ),
        (
            "two escrows",
            escrow(&[("a", Escrow::Sound), ("b", Escrow::Sound)]),
            false,
        ),
        (
            "an escrow leak",
            escrow(&[("a", Escrow::Sound), ("b", Escrow::Leak)]),
            false,
        ),
        (
            "a pinned consume",
            escrow(&[("a", Escrow::Sound), ("b", Escrow::ConsumePinned)]),
            false,
        ),
        (
            "bounded payouts",
            payout(Payout::Bounded, &["p1", "p2"]),
            false,
        ),
        (
            "livelocked payouts",
            payout(Payout::NoEscalation, &["p1", "p2"]),
            false,
        ),
    ];
    for (name, model, strict) in rows {
        let full = check(&model, &config(FairnessMode::None, false)).unwrap();
        let reduced = check(&model, &config(FairnessMode::None, true)).unwrap();
        assert!(
            reduced.stats.por_applied && !full.stats.por_applied,
            "{name}"
        );
        let expected = verdict(&full.outcome);
        assert_eq!(verdict(&reduced.outcome), expected, "{name}");
        if expected.is_none() {
            assert!(
                reduced.stats.states_explored <= full.stats.states_explored,
                "{name}"
            );
        }
        if strict {
            assert!(
                reduced.stats.states_explored < full.stats.states_explored,
                "{name}"
            );
        }
        if let McOutcome::Violation(trace) = &reduced.outcome {
            replay(&model, trace).unwrap();
        }
    }
}

#[test]
fn frames_drive_independence() {
    let orders = orders(&[("1", Order::Sound), ("2", Order::Sound)]);
    let escrows = escrow(&[("a", Escrow::Sound), ("b", Escrow::Sound)]);
    let mut shared = escrows.clone();
    shared.laws.push(LawSpec::Conservation {
        name: "buyers".into(),
        terms: vec![
            (obj(ACCOUNT, "buyer_a"), prop("balance")),
            (obj(ACCOUNT, "buyer_b"), prop("balance")),
        ],
        total: 10,
    });
    let rows = [
        (&orders, "place_1", "place_2", true),
        (&orders, "place_1", "pack_1", false),
        (&escrows, "open_a", "open_b", true),
        (&escrows, "open_a", "release_a", false),
        (&shared, "open_a", "open_b", false),
    ];
    for (model, a, b, expected) in rows {
        assert_eq!(independent(model, a, b).unwrap(), expected, "{a} / {b}");
        assert_eq!(independent(model, b, a).unwrap(), expected, "{b} / {a}");
    }
    let frames = [
        (
            &escrows,
            "release_a",
            &[
                ("escrow", "status"),
                ("escrow", "amount"),
                ("seller", "balance"),
            ][..],
            "escrow",
        ),
        (
            &orders,
            "pack_1",
            &[("o", "status"), ("o", "units"), ("s", "qty")][..],
            "",
        ),
    ];
    for (model, name, touched, consumed) in frames {
        let frame = model.frame(model.action(name).unwrap()).unwrap();
        let expected: BTreeSet<ReadPath> = touched.iter().map(|(a, p)| path(a, p)).collect();
        assert_eq!(
            (&frame.read_frame, &frame.write_frame),
            (&expected, &expected),
            "{name}"
        );
        let consume: BTreeSet<String> = slots(&[consumed])
            .into_iter()
            .filter(|s| !s.is_empty())
            .collect();
        assert_eq!(frame.claim_frame.consume, consume, "{name}");
    }
}

#[test]
fn lifecycles_derive_from_ir_or_fail_closed() {
    let timer = |millis: &str| json!({"kind": "timer", "millis": millis});
    let event = json!({"trigger": {"kind": "event", "event": "bounced"}});
    let guarded = json!({"guards":[{"params":[],"body":{"lets":[{"id":0,"ty":{"kind":"int","lo":i64::MIN.to_string(),"hi":i64::MAX.to_string()},"op":{"kind":"read","path":{"alias":"self","property":"x"}}},{"id":1,"ty":{"kind":"int","lo":i64::MIN.to_string(),"hi":i64::MAX.to_string()},"op":{"kind":"const","value":{"kind":"int","value":0}}},{"id":2,"ty":{"kind":"bool"},"op":{"kind":"bin","fun":"gt","lhs":0,"rhs":1}}],"result":2}}]});
    let rows = [
        (json!({"trigger": timer("1500")}), 1000, Ok(Some(2))),
        (json!({"trigger": timer("1000")}), 1000, Ok(Some(1))),
        (json!({}), 1000, Ok(None)),
        (event, 1000, Err("unsupported")),
        (guarded, 1000, Err("unsupported")),
        (json!({"trigger": timer("1000")}), 0, Err("invalid")),
        (json!({"trigger": timer("soon")}), 1000, Err("invalid")),
    ];
    for (extra, tick, expected) in rows {
        let mut transition = json!({"id": "go", "from": ["a"], "to": "b"});
        transition
            .as_object_mut()
            .unwrap()
            .extend(extra.as_object().unwrap().clone());
        let ir: Lifecycle = serde_json::from_value(json!({
            "property": "status", "initial": ["a"], "terminal": ["b"], "transitions": [transition],
        }))
        .unwrap();
        let got = LifecycleModel::from_ir(&ir, tick).map(|model| model.transitions[0].timer_ticks);
        let got = got.map_err(|error| match error {
            McError::Unsupported(_) => "unsupported",
            McError::Invalid(_) => "invalid",
            McError::Admission(_) => "admission",
        });
        assert_eq!(got, expected, "{ir:?}");
    }
}
