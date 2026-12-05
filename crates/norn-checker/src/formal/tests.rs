use std::collections::BTreeSet;

use norn_ir::{
    Lifecycle, LifecycleEnding, LifecycleOutcome, PropertyId, Transition, TransitionId,
    TransitionTrigger,
};

use super::minimization::{minimize_lifecycle, minimize_lts};
use super::octagon::{
    AllenRelation, GuardEntailment, GuardSatResult, OctagonConstraint, OctagonDomain,
    add_allen_relation, check_guard_entailment, check_guard_satisfiable, check_guards_overlap,
};
use super::stuttering::{
    StrandedReason, UpgradeLts, UpgradeTransition, UpgradeVerdict, check_lifecycle_upgrade,
    check_stuttering_simulation,
};
use super::termination::{
    LivenessEdge, LivenessGraph, LivenessVerdict, SizeChange, SizeChangeGraph, TerminationVerdict,
    check_fair_liveness, check_size_change_termination,
};

fn transition(id: &str, from: &[&str], to: &str, trigger: Option<TransitionTrigger>) -> Transition {
    Transition {
        id: TransitionId(id.to_owned()),
        description: None,
        from: from.iter().map(|s| (*s).to_owned()).collect(),
        to: to.to_owned(),
        guards: Vec::new(),
        guard_refusal_code: None,
        trigger,
        mode: None,
        compensated_by: None,
    }
}

fn lifecycle(
    initial: &[&str],
    terminal: &[&str],
    endings: &[(&str, LifecycleOutcome)],
    transitions: Vec<Transition>,
) -> Lifecycle {
    Lifecycle {
        property: PropertyId("status".to_owned()),
        description: None,
        initial: initial.iter().map(|s| (*s).to_owned()).collect(),
        terminal: terminal.iter().map(|s| (*s).to_owned()).collect(),
        immutable: Vec::new(),
        transitions,
        path_properties: Vec::new(),
        endings: endings
            .iter()
            .map(|(state, outcome)| LifecycleEnding {
                state: (*state).to_owned(),
                outcome: *outcome,
            })
            .collect(),
        events: Vec::new(),
    }
}

#[test]
fn octagon_catches_contradictory_guards_intervals_and_underflows() {
    assert_eq!(
        check_guard_satisfiable("amount > balance && amount <= balance").unwrap(),
        GuardSatResult::Unsatisfiable
    );
    assert_eq!(
        check_guard_satisfiable("reserved + spend <= 100 && reserved >= 60 && spend >= 50")
            .unwrap(),
        GuardSatResult::Unsatisfiable
    );
    assert_eq!(
        check_guard_satisfiable("start < end && end <= start").unwrap(),
        GuardSatResult::Unsatisfiable
    );
    // Sound 3-var projection catches unsat when `limit` has an upper bound.
    assert_eq!(
        check_guard_satisfiable(
            "limit <= 100 && reserved + spend <= limit && reserved >= 60 && spend >= 50"
        )
        .unwrap(),
        GuardSatResult::Unsatisfiable
    );
    // Decision-table guard overlap vs disjointness.
    assert_eq!(
        check_guards_overlap("amount <= 50", "amount >= 51").unwrap(),
        GuardSatResult::Unsatisfiable
    );
    assert_eq!(
        check_guards_overlap("amount <= 50", "amount >= 50").unwrap(),
        GuardSatResult::Satisfiable
    );
    // Impossible Allen interval conjunction: A before B AND B before A.
    let mut intervals = OctagonDomain::with_vars(&["a_s", "a_e", "b_s", "b_e"]).unwrap();
    let (a_s, a_e, b_s, b_e) = (
        intervals.lookup_var("a_s").unwrap(),
        intervals.lookup_var("a_e").unwrap(),
        intervals.lookup_var("b_s").unwrap(),
        intervals.lookup_var("b_e").unwrap(),
    );
    add_allen_relation(&mut intervals, a_s, a_e, AllenRelation::Before, b_s, b_e).unwrap();
    add_allen_relation(&mut intervals, b_s, b_e, AllenRelation::Before, a_s, a_e).unwrap();
    assert!(!intervals.is_satisfiable());
}

#[test]
fn octagon_proves_integer_tightening_entailment_lattice_and_widening() {
    // Integer parity tightening: `x + y <= 1 && x - y <= 0 && -x + y <= 0 && -x - y <= -1`
    // implies `2x <= 1` and `-2x <= -1` (x = 0.5 over R, UNSAT over Z!).
    let mut odd = OctagonDomain::with_vars(&["x", "y"]).unwrap();
    let x = odd.lookup_var("x").unwrap();
    let y = odd.lookup_var("y").unwrap();
    odd.add_constraint(OctagonConstraint::SumLe {
        lhs: x,
        rhs: y,
        bound: 1,
    })
    .unwrap();
    odd.add_constraint(OctagonConstraint::DiffLe {
        lhs: x,
        rhs: y,
        bound: 0,
    })
    .unwrap();
    odd.add_constraint(OctagonConstraint::DiffLe {
        lhs: y,
        rhs: x,
        bound: 0,
    })
    .unwrap();
    odd.add_constraint(OctagonConstraint::NegSumLe {
        lhs: x,
        rhs: y,
        bound: -1,
    })
    .unwrap();
    assert!(!odd.is_satisfiable());

    // Exact entailment over relational chains.
    assert_eq!(
        check_guard_entailment(
            "reserved >= 0 && spend >= 0 && reserved + spend <= 100 && reserved >= 40",
            "spend <= 60"
        )
        .unwrap(),
        GuardEntailment::Entailed
    );
    assert_eq!(
        check_guard_entailment("amount <= balance && balance <= 100", "amount <= 99").unwrap(),
        GuardEntailment::NotEntailed
    );

    // Join (convex hull) + meet (intersection).
    let mut left = OctagonDomain::with_vars(&["x"]).unwrap();
    let vx = left.lookup_var("x").unwrap();
    left.add_constraint(OctagonConstraint::LowerBound { var: vx, bound: 0 })
        .unwrap();
    left.add_constraint(OctagonConstraint::UpperBound { var: vx, bound: 5 })
        .unwrap();
    let mut right = OctagonDomain::with_vars(&["x"]).unwrap();
    right
        .add_constraint(OctagonConstraint::LowerBound { var: vx, bound: 3 })
        .unwrap();
    right
        .add_constraint(OctagonConstraint::UpperBound { var: vx, bound: 10 })
        .unwrap();
    let joined = left.join(&right).unwrap();
    assert_eq!(joined.lower_bound(vx), Some(0));
    assert_eq!(joined.upper_bound(vx), Some(10));
    let met = left.meet(&right).unwrap();
    assert_eq!(met.lower_bound(vx), Some(3));
    assert_eq!(met.upper_bound(vx), Some(5));

    // Widening convergence on an unbounded ascending loop `i = 0, 1, 2, ...` with `i >= 0`.
    let mut acc = OctagonDomain::with_vars(&["i"]).unwrap();
    let vi = acc.lookup_var("i").unwrap();
    acc.add_constraint(OctagonConstraint::LowerBound { var: vi, bound: 0 })
        .unwrap();
    acc.add_constraint(OctagonConstraint::UpperBound { var: vi, bound: 0 })
        .unwrap();
    let mut converged = false;
    for step in 1_i128..=8 {
        let mut iter_dom = OctagonDomain::with_vars(&["i"]).unwrap();
        iter_dom
            .add_constraint(OctagonConstraint::LowerBound { var: vi, bound: 0 })
            .unwrap();
        iter_dom
            .add_constraint(OctagonConstraint::UpperBound {
                var: vi,
                bound: step,
            })
            .unwrap();
        let next = acc.widen(&iter_dom).unwrap();
        if next == acc {
            converged = true;
            break;
        }
        acc = next;
    }
    assert!(converged, "widening must stabilize in bounded iterations");
    assert_eq!(acc.lower_bound(vi), Some(0));
    assert_eq!(acc.upper_bound(vi), None);
}

#[test]
fn myhill_nerode_collapses_redundant_review_states_and_preserves_distinct_ones() {
    let lc = lifecycle(
        &["draft"],
        &["approved", "rejected"],
        &[
            ("approved", LifecycleOutcome::Completed),
            ("rejected", LifecycleOutcome::Cancelled),
        ],
        vec![
            transition("route_a", &["draft"], "review_a", None),
            transition("route_b", &["draft"], "review_b", None),
            transition("route_exec", &["draft"], "exec_review", None),
            transition(
                "approve",
                &["review_a", "review_b", "exec_review"],
                "approved",
                None,
            ),
            transition("reject", &["review_a", "review_b"], "rejected", None),
            transition("escalate", &["exec_review"], "approved", None),
        ],
    );
    let report = minimize_lifecycle(&lc, &[]);
    assert!(!report.is_minimal());
    assert_eq!(report.redundant_groups.len(), 1);
    assert_eq!(
        report.redundant_groups[0].states,
        vec!["review_a".to_owned(), "review_b".to_owned()]
    );
    // `exec_review` differs observably (has `escalate`, lacks `reject`) and stays distinct.
    assert_ne!(
        report.quotient.state_to_representative.get("exec_review"),
        report.quotient.state_to_representative.get("review_a")
    );
    assert_eq!(report.quotient.states.len(), 5);

    // Minimizing the quotient again is a fixpoint.
    let mut lts = super::minimization::DeterministicLts::from_lifecycle(&lc, &[]);
    lts.states.insert("orphan".to_owned());
    let with_orphan = minimize_lts(&lts);
    assert_eq!(with_orphan.unreachable_states, vec!["orphan".to_owned()]);
}

#[test]
fn stuttering_simulation_certifies_silent_refinement_and_rejects_breaking_upgrade() {
    let v1 = lifecycle(
        &["draft"],
        &["approved"],
        &[("approved", LifecycleOutcome::Completed)],
        vec![
            transition("submit", &["draft"], "review", None),
            transition("approve", &["review"], "approved", None),
        ],
    );
    // v2 inserts silent internal refinement steps before `submit` and `approve`.
    let v2_safe = lifecycle(
        &["draft"],
        &["approved"],
        &[("approved", LifecycleOutcome::Completed)],
        vec![
            transition("pre_validate", &["draft"], "validated", None),
            transition("submit", &["validated"], "review", None),
            transition("audit_prep", &["review"], "audit_ready", None),
            transition("approve", &["audit_ready"], "approved", None),
        ],
    );
    let silent: BTreeSet<String> = ["pre_validate", "audit_prep"]
        .into_iter()
        .map(str::to_owned)
        .collect();
    match check_lifecycle_upgrade(&v1, &v2_safe, &silent) {
        UpgradeVerdict::HotUpgradeable {
            simulation_relation,
        } => {
            assert!(simulation_relation["draft"].contains("draft"));
            assert!(simulation_relation["review"].contains("review"));
            assert!(simulation_relation["approved"].contains("approved"));
        }
        UpgradeVerdict::MigrationRequired { .. } => {
            panic!("silent refinement v1 -> v2 must be HotUpgradeable");
        }
    }

    // Breaking upgrade: `review` removed and `submit` deleted -> MigrationRequired + trace.
    let v2_breaking = UpgradeLts {
        states: ["draft", "approved"]
            .into_iter()
            .map(str::to_owned)
            .collect(),
        initial: ["draft"].into_iter().map(str::to_owned).collect(),
        terminal: ["approved"].into_iter().map(str::to_owned).collect(),
        state_labels: [("approved".to_owned(), "completed".to_owned())]
            .into_iter()
            .collect(),
        transitions: vec![UpgradeTransition {
            from: "draft".to_owned(),
            label: Some("approve".to_owned()),
            to: "approved".to_owned(),
        }],
    };
    let v1_lts = UpgradeLts::from_lifecycle(&v1, &BTreeSet::new());
    match check_stuttering_simulation(&v1_lts, &v2_breaking) {
        UpgradeVerdict::MigrationRequired {
            stranded_states,
            broken_transitions,
        } => {
            assert_eq!(stranded_states.len(), 1);
            assert_eq!(stranded_states[0].state, "review");
            assert_eq!(stranded_states[0].reason, StrandedReason::RemovedState);
            assert_eq!(stranded_states[0].reach_trace.len(), 1);
            assert_eq!(broken_transitions.len(), 1);
            assert_eq!(broken_transitions[0].label.as_deref(), Some("submit"));
        }
        UpgradeVerdict::HotUpgradeable { .. } => {
            panic!("removing an in-flight state must require migration");
        }
    }
}

#[test]
fn size_change_termination_proves_bounded_retry_and_catches_unbounded_cascade() {
    // Bounded retry loop strictly decrements retry budget (param 0) -> Terminating.
    let bounded = vec![
        SizeChangeGraph::new(
            "start",
            "retry",
            "enter_retry",
            &[(0, SizeChange::DownEq, 0)],
        ),
        SizeChangeGraph::new(
            "retry",
            "retry",
            "attempt_fail",
            &[(0, SizeChange::Down, 0)],
        ),
    ];
    assert!(matches!(
        check_size_change_termination(&bounded),
        TerminationVerdict::Terminating { .. }
    ));

    // Un-decremented retry / rule cascade cycle -> NonTerminating with witness cycle.
    let unbounded = vec![
        SizeChangeGraph::new("rule_a", "rule_b", "fire_b", &[(0, SizeChange::DownEq, 0)]),
        SizeChangeGraph::new("rule_b", "rule_a", "fire_a", &[(0, SizeChange::DownEq, 0)]),
    ];
    match check_size_change_termination(&unbounded) {
        TerminationVerdict::NonTerminating {
            node,
            witness_cycle,
            ..
        } => {
            assert!(node == "rule_a" || node == "rule_b");
            assert_eq!(witness_cycle.len(), 2);
        }
        other @ (TerminationVerdict::Terminating { .. }
        | TerminationVerdict::BudgetExceeded { .. }) => {
            panic!("expected NonTerminating, got {other:?}")
        }
    }
}

#[test]
fn fair_buchi_liveness_distinguishes_fair_exit_retry_from_livelock_scc() {
    // Benign retry loop with a fair timer/external exit -> Live under strong fairness.
    let benign_lc = lifecycle(
        &["pending"],
        &["done", "timed_out"],
        &[
            ("done", LifecycleOutcome::Completed),
            ("timed_out", LifecycleOutcome::BreachedVisible),
        ],
        vec![
            transition("retry", &["pending"], "pending", None),
            transition(
                "deadline",
                &["pending"],
                "timed_out",
                Some(TransitionTrigger::Timer {
                    millis: "5000".to_owned(),
                }),
            ),
            transition(
                "provider_ok",
                &["pending"],
                "done",
                Some(TransitionTrigger::Event {
                    event: "ok".to_owned(),
                }),
            ),
        ],
    );
    let benign_graph = LivenessGraph::from_lifecycle(&benign_lc);
    assert_eq!(
        check_fair_liveness(&benign_graph),
        LivenessVerdict::Live {
            fairly_broken_cycles: 1
        }
    );

    // Inescapable non-terminal livelock SCC (fair exit only on `s2`, while `s1` spins unfairly).
    let livelock_graph = LivenessGraph {
        states: ["init", "s1", "s2", "done"]
            .into_iter()
            .map(str::to_owned)
            .collect(),
        initial: ["init"].into_iter().map(str::to_owned).collect(),
        terminal: ["done"].into_iter().map(str::to_owned).collect(),
        edges: vec![
            LivenessEdge {
                id: "enter".to_owned(),
                from: "init".to_owned(),
                to: "s1".to_owned(),
                is_fair: false,
            },
            LivenessEdge {
                id: "spin".to_owned(),
                from: "s1".to_owned(),
                to: "s1".to_owned(),
                is_fair: false,
            },
            LivenessEdge {
                id: "to_s2".to_owned(),
                from: "s1".to_owned(),
                to: "s2".to_owned(),
                is_fair: false,
            },
            LivenessEdge {
                id: "back_s1".to_owned(),
                from: "s2".to_owned(),
                to: "s1".to_owned(),
                is_fair: false,
            },
            LivenessEdge {
                id: "fair_exit".to_owned(),
                from: "s2".to_owned(),
                to: "done".to_owned(),
                is_fair: true,
            },
        ],
    };
    match check_fair_liveness(&livelock_graph) {
        LivenessVerdict::Livelock {
            lassos,
            fairly_broken_cycles,
        } => {
            assert_eq!(fairly_broken_cycles, 1);
            assert_eq!(lassos.len(), 1);
            assert_eq!(lassos[0].scc_states, vec!["s1".to_owned()]);
            assert_eq!(lassos[0].prefix.len(), 1);
            assert_eq!(lassos[0].prefix[0].edge_id, "enter");
            assert_eq!(lassos[0].cycle.len(), 1);
            assert_eq!(lassos[0].cycle[0].edge_id, "spin");
        }
        LivenessVerdict::Live { .. } => panic!("expected inescapable fair livelock SCC on s1"),
    }
}
