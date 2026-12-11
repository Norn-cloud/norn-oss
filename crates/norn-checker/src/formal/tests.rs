use std::collections::{BTreeMap, BTreeSet};

use norn_ir::{
    LawIR, Lifecycle, LifecycleEnding, LifecycleOutcome, PropertyId, Transition, TransitionId,
    TransitionTrigger,
};

use super::agreement::{
    AgreementVerdict, SymbolicWitness, verify_octagon_witness, verify_symbolic_agreement,
};
use super::law_lock::{
    LawLockApproval, LawLockVerdict, LawSetEntryStatus, LockEvidence, check_law_set_lock,
    check_law_set_lock_with_approvals, check_law_weakening,
};

use super::minimization::{minimize_lifecycle, minimize_lts};
use super::octagon::{
    AllenRelation, GuardEntailment, GuardSatResult, OctagonConstraint, OctagonDomain,
    add_allen_relation, check_guard_entailment, check_guard_satisfiable, check_guards_overlap,
};
use super::stuttering::{
    StrandedReason, UpgradeLts, UpgradeVerdict, check_lifecycle_upgrade,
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
    use GuardSatResult::{Satisfiable as Sat, Unsatisfiable as Unsat};
    for guard in [
        "amount > balance && amount <= balance",
        "reserved + spend <= 100 && reserved >= 60 && spend >= 50",
        "start < end && end <= start",
        "limit <= 100 && reserved + spend <= limit && reserved >= 60 && spend >= 50",
    ] {
        assert_eq!(check_guard_satisfiable(guard).unwrap(), Unsat);
    }
    let overlap = |guard: &str| check_guards_overlap("amount <= 50", guard).unwrap();
    for (guard, expected) in [("amount >= 51", Unsat), ("amount >= 50", Sat)] {
        assert_eq!(overlap(guard), expected);
    }
    for (expr, sat) in [
        ("x > 0.1 and x < 1/5", true),
        ("x <= 1/3 and x >= 0.34", false),
    ] {
        assert_eq!(super::law_lock::rational_satisfiable(expr), Ok(sat));
    }
    let concat = "input.a + input.b != input.b + input.a";
    let unknown = std::collections::BTreeSet::new();
    assert!(super::law_lock::declared_guard_satisfiable(concat, &unknown, &unknown).is_err());
    let vars = ["a_s", "a_e", "b_s", "b_e"];
    let mut intervals = OctagonDomain::with_vars(&vars).unwrap();
    let [a_s, a_e, b_s, b_e] = vars.map(|var| intervals.lookup_var(var).unwrap());
    add_allen_relation(&mut intervals, a_s, a_e, AllenRelation::Before, b_s, b_e).unwrap();
    add_allen_relation(&mut intervals, b_s, b_e, AllenRelation::Before, a_s, a_e).unwrap();
    assert!(!intervals.is_satisfiable());
}

#[test]
fn octagon_proves_integer_tightening_entailment_lattice_and_widening() {
    use GuardEntailment::{Entailed, NotEntailed};
    let mut odd = OctagonDomain::with_vars(&["x", "y"]).unwrap();
    let [x, y] = ["x", "y"].map(|var| odd.lookup_var(var).unwrap());
    let sum = |lhs, rhs, bound| OctagonConstraint::SumLe { lhs, rhs, bound };
    let diff = |lhs, rhs, bound| OctagonConstraint::DiffLe { lhs, rhs, bound };
    let neg = |lhs, rhs, bound| OctagonConstraint::NegSumLe { lhs, rhs, bound };
    for constraint in [sum(x, y, 1), diff(x, y, 0), diff(y, x, 0), neg(x, y, -1)] {
        odd.add_constraint(constraint).unwrap();
    }
    assert!(!odd.is_satisfiable());

    let entails = |premise: &str, claim: &str| check_guard_entailment(premise, claim).unwrap();
    let budget = "reserved >= 0 && spend >= 0 && reserved + spend <= 100 && reserved >= 40";
    assert_eq!(entails(budget, "spend <= 60"), Entailed);
    let balance = "amount <= balance && balance <= 100";
    assert_eq!(entails(balance, "amount <= 99"), NotEntailed);

    let lower = |var, bound| OctagonConstraint::LowerBound { var, bound };
    let upper = |var, bound| OctagonConstraint::UpperBound { var, bound };
    let interval = |low, high| {
        let mut d = OctagonDomain::with_vars(&["x"]).unwrap();
        let var = d.lookup_var("x").unwrap();
        d.add_constraint(lower(var, low)).unwrap();
        d.add_constraint(upper(var, high)).unwrap();
        d
    };
    let (left, right) = (interval(0, 5), interval(3, 10));
    let vx = left.lookup_var("x").unwrap();
    let bounds = |d: &OctagonDomain| (d.lower_bound(vx), d.upper_bound(vx));
    assert_eq!(bounds(&left.join(&right).unwrap()), (Some(0), Some(10)));
    assert_eq!(bounds(&left.meet(&right).unwrap()), (Some(3), Some(5)));

    let fixed = interval(0, 0)
        .widened_fixpoint(8, |d| {
            Ok(match d.upper_bound(vx) {
                Some(n) => interval(0, n.saturating_add(1)),
                None => d.clone(),
            })
        })
        .unwrap()
        .expect("widening stabilizes");
    assert_eq!(bounds(&fixed), (Some(0), None));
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
    assert_ne!(
        report.quotient.state_to_representative.get("exec_review"),
        report.quotient.state_to_representative.get("review_a")
    );
    assert_eq!(report.quotient.states.len(), 5);

    let mut lts = super::minimization::DeterministicLts::from_lifecycle(&lc, &[]);
    lts.states.insert("orphan".to_owned());
    let with_orphan = minimize_lts(&lts);
    assert_eq!(with_orphan.unreachable_states, vec!["orphan".to_owned()]);
}

#[test]
fn stuttering_simulation_certifies_silent_refinement_and_rejects_breaking_upgrade() {
    let approval = |transitions| {
        let endings = [("approved", LifecycleOutcome::Completed)];
        lifecycle(&["draft"], &["approved"], &endings, transitions)
    };
    let v1 = approval(vec![
        transition("submit", &["draft"], "review", None),
        transition("approve", &["review"], "approved", None),
    ]);
    let v2_safe = approval(vec![
        transition("pre_validate", &["draft"], "validated", None),
        transition("submit", &["validated"], "review", None),
        transition("audit_prep", &["review"], "audit_ready", None),
        transition("approve", &["audit_ready"], "approved", None),
    ]);
    let silent = BTreeSet::from(["pre_validate".to_owned(), "audit_prep".to_owned()]);
    let UpgradeVerdict::HotUpgradeable {
        simulation_relation,
    } = check_lifecycle_upgrade(&v1, &v2_safe, &silent)
    else {
        panic!("silent refinement v1 -> v2 must be HotUpgradeable");
    };
    for state in ["draft", "review", "approved"] {
        assert!(simulation_relation[state].contains(state));
    }

    let breaking = approval(vec![transition("approve", &["draft"], "approved", None)]);
    let v2_breaking = UpgradeLts::from_lifecycle(&breaking, &BTreeSet::new());
    let v1_lts = UpgradeLts::from_lifecycle(&v1, &BTreeSet::new());
    let UpgradeVerdict::MigrationRequired {
        stranded_states,
        broken_transitions,
    } = check_stuttering_simulation(&v1_lts, &v2_breaking)
    else {
        panic!("removing an in-flight state must require migration");
    };
    assert_eq!(stranded_states.len(), 1);
    assert_eq!(stranded_states[0].state, "review");
    assert_eq!(stranded_states[0].reason, StrandedReason::RemovedState);
    assert_eq!(stranded_states[0].reach_trace.len(), 1);
    assert_eq!(broken_transitions.len(), 1);
    assert_eq!(broken_transitions[0].label.as_deref(), Some("submit"));
}

#[test]
fn size_change_termination_proves_bounded_retry_and_catches_unbounded_cascade() {
    let bounded = [
        ("start", "enter_retry", SizeChange::DownEq),
        ("retry", "attempt_fail", SizeChange::Down),
    ]
    .map(|(from, label, order)| SizeChangeGraph::new(from, "retry", label, &[(0, order, 0)]));
    assert!(matches!(
        check_size_change_termination(&bounded),
        TerminationVerdict::Terminating { .. }
    ));

    let arcs = [(0, SizeChange::DownEq, 0)];
    let unbounded = [
        ("rule_a", "rule_b", "fire_b"),
        ("rule_b", "rule_a", "fire_a"),
    ]
    .map(|(from, to, label)| SizeChangeGraph::new(from, to, label, &arcs));
    let verdict = check_size_change_termination(&unbounded);
    let TerminationVerdict::NonTerminating {
        node,
        witness_cycle,
        ..
    } = &verdict
    else {
        panic!("expected NonTerminating, got {verdict:?}");
    };
    assert!(node == "rule_a" || node == "rule_b");
    assert_eq!(witness_cycle.len(), 2);
}

#[test]
fn fair_buchi_liveness_distinguishes_fair_exit_retry_from_livelock_scc() {
    use TransitionTrigger::{Event, Timer};
    let (millis, event) = ("5000".to_owned(), "ok".to_owned());
    let (timer, event) = (Some(Timer { millis }), Some(Event { event }));
    let benign_lc = lifecycle(
        &["pending"],
        &["done", "timed_out"],
        &[
            ("done", LifecycleOutcome::Completed),
            ("timed_out", LifecycleOutcome::BreachedVisible),
        ],
        vec![
            transition("retry", &["pending"], "pending", None),
            transition("deadline", &["pending"], "timed_out", timer),
            transition("provider_ok", &["pending"], "done", event),
        ],
    );
    let benign_graph = LivenessGraph::from_lifecycle(&benign_lc);
    assert_eq!(
        check_fair_liveness(&benign_graph),
        LivenessVerdict::Live {
            fairly_broken_cycles: 1
        }
    );

    let set = |states: &[&str]| states.iter().map(|s| (*s).to_owned()).collect();
    let livelock_graph = LivenessGraph {
        states: set(&["init", "s1", "s2", "done"]),
        initial: set(&["init"]),
        terminal: set(&["done"]),
        edges: [
            ("enter", "init", "s1", false),
            ("spin", "s1", "s1", false),
            ("to_s2", "s1", "s2", false),
            ("back_s1", "s2", "s1", false),
            ("fair_exit", "s2", "done", true),
        ]
        .map(|(id, from, to, is_fair)| LivenessEdge {
            id: id.into(),
            from: from.into(),
            to: to.into(),
            is_fair,
        })
        .to_vec(),
    };
    let LivenessVerdict::Livelock {
        lassos,
        fairly_broken_cycles,
    } = check_fair_liveness(&livelock_graph)
    else {
        panic!("expected inescapable fair livelock SCC on s1");
    };
    assert_eq!(fairly_broken_cycles, 1);
    assert_eq!(lassos.len(), 1);
    assert_eq!(lassos[0].scc_states, vec!["s1".to_owned()]);
    assert_eq!(lassos[0].prefix.len(), 1);
    assert_eq!(lassos[0].prefix[0].edge_id, "enter");
    assert_eq!(lassos[0].cycle.len(), 1);
    assert_eq!(lassos[0].cycle[0].edge_id, "spin");
}

fn predicate_law(id: &str, expr: &str, condition: Option<&str>) -> LawIR {
    let mut doc = serde_json::json!({
        "lawVersion": "0.1",
        "id": id,
        "owner": "finance",
        "severity": "error",
        "rationale": "Protect integer ceiling.",
        "provenance": {"source": "authoring_sdk"},
        "scope": {"root": {"kind": "entity", "id": "finance.Order"}, "objectTypes": ["finance.Order"]},
        "subject": "finance.Order",
        "modality": {"kind": "always"},
        "response": {"kind": "predicate", "expression": expr}
    });
    if let Some(cond) = condition {
        doc["condition"] = cond.into();
    }
    serde_json::from_value(doc).unwrap()
}

#[test]
fn law_lock_proves_strengthening_refutes_weakening_and_fails_closed_on_nonlinear() {
    let stronger = check_law_weakening("self.amount <= 1000", "self.amount <= 500", &[]);
    assert_eq!(
        stronger.verdict,
        LawLockVerdict::Kept {
            evidence: LockEvidence::CheckedProof
        }
    );
    let LawLockVerdict::Weaker {
        counterexample,
        runtime_confirmed,
    } = check_law_weakening("self.amount <= 500", "self.amount <= 1000", &[]).verdict
    else {
        panic!("expected Weaker verdict");
    };
    assert!(
        runtime_confirmed
            && counterexample["self.amount"] > 500
            && counterexample["self.amount"] <= 1000
    );
    let LawLockVerdict::Weaker {
        counterexample: cx,
        runtime_confirmed: ok,
    } = check_law_weakening(
        "self.reserved + self.spend <= 100",
        "self.reserved + self.spend <= 150",
        &["self.reserved >= 0", "self.spend >= 0"],
    )
    .verdict
    else {
        panic!("expected multi-variable Weaker verdict");
    };
    let (r, s) = (cx["self.reserved"], cx["self.spend"]);
    assert!(ok && r >= 0 && s >= 0 && r + s > 100 && r + s <= 150);
    let nl = check_law_weakening(
        "self.price * self.qty <= 1000",
        "self.price * self.qty <= 500",
        &[],
    );
    assert!(matches!(nl.verdict, LawLockVerdict::Unknown { .. }));
}

#[test]
fn law_set_lock_tracks_all_statuses_and_requires_explicit_approval() {
    let old_laws = vec![
        predicate_law("law.kept", "self.amount <= 1000", None),
        predicate_law("law.signed", "self.temp >= -100", None),
        predicate_law("law.weaker", "self.amount <= 500", None),
        predicate_law("law.removed", "self.amount >= 0", None),
        predicate_law("law.unknown", "self.a * self.b <= 10", None),
        predicate_law("law.concat", "self.a + self.b == self.b + self.a", None),
    ];
    let new_laws = vec![
        predicate_law("law.kept", "self.amount <= 500", None),
        predicate_law("law.signed", "self.temp >= -90", None),
        predicate_law("law.weaker", "self.amount <= 500", Some("self.tier <= 1")),
        predicate_law("law.added", "self.spend <= 200", None),
        predicate_law("law.unknown", "self.a * self.b <= 5", None),
        predicate_law("law.concat", "true", None),
    ];
    let blocked = check_law_set_lock(&old_laws, &new_laws);
    let blocked_ids = ["law.concat", "law.removed", "law.unknown", "law.weaker"];
    assert!(!blocked.is_admitted() && blocked.blocking_law_ids == blocked_ids);
    let st: BTreeMap<&str, &LawSetEntryStatus> = blocked
        .entries
        .iter()
        .map(|e| (e.law_id.as_str(), &e.status))
        .collect();
    for kept in ["law.kept", "law.signed"] {
        assert!(matches!(
            st[kept],
            LawSetEntryStatus::Kept {
                evidence: LockEvidence::CheckedProof
            }
        ));
    }
    assert!(matches!(st["law.added"], LawSetEntryStatus::Added));
    assert!(matches!(st["law.removed"], LawSetEntryStatus::Removed));
    assert!(matches!(
        st["law.weaker"],
        LawSetEntryStatus::Weaker {
            runtime_confirmed: true,
            ..
        }
    ));
    for id in ["law.concat", "law.unknown"] {
        assert!(matches!(st[id], LawSetEntryStatus::Unknown { .. }));
    }
    let approvals: Vec<_> = blocked_ids
        .into_iter()
        .map(|id| LawLockApproval {
            law_id: id.to_owned(),
            approver: "alice".to_owned(),
            rationale: "Reviewed migration waiver".to_owned(),
        })
        .collect();
    assert!(check_law_set_lock_with_approvals(&old_laws, &new_laws, &approvals).is_admitted());
}

#[test]
fn symbolic_agreement_distinguishes_agreed_violated_unconfirmed_and_misread() {
    use OctagonConstraint::{DiffLe, LowerBound};
    let witness = |id: &str, vars: &[(&str, i128)], symbolic_outcome| SymbolicWitness {
        witness_id: id.to_owned(),
        assignments: vars.iter().map(|(k, v)| ((*k).to_owned(), *v)).collect(),
        symbolic_outcome,
    };
    let within = [("self.amount", 400), ("input.limit", 500)];
    let over = [("self.amount", 600), ("input.limit", 500)];
    let witnesses = [
        witness("w_agreed", &within, true),
        witness("w_violated", &over, false),
        witness("w_unconfirmed", &[("self.other", 600)], false),
        witness("w_misread", &over, true),
    ];
    let report = verify_symbolic_agreement("self.amount <= input.limit", &witnesses);
    assert_eq!(report.compared_paths, 3);
    assert_eq!(report.uncompared_paths, 1);
    assert!(!report.is_sound_agreement());
    assert_eq!(report.misreads.len(), 1);
    assert_eq!(report.misreads[0].witness_id, "w_misread");
    assert!(report.misreads[0].symbolic_outcome());
    assert!(!report.misreads[0].runtime_outcome());
    assert_eq!(report.verdicts[0], AgreementVerdict::Agreed);
    assert!(matches!(
        &report.verdicts[1],
        AgreementVerdict::Violated { witness_id, .. } if witness_id == "w_violated"
    ));
    assert!(matches!(
        &report.verdicts[2],
        AgreementVerdict::Unconfirmed { witness_id, .. } if witness_id == "w_unconfirmed"
    ));
    assert!(matches!(
        &report.verdicts[3],
        AgreementVerdict::Misread {
            witness_id,
            symbolic_outcome: true,
            runtime_outcome: false,
            ..
        } if witness_id == "w_misread"
    ));

    let vars = ["amount", "limit"];
    let mut dom = OctagonDomain::with_vars(&vars).unwrap();
    let [lhs, rhs] = vars.map(|var| dom.lookup_var(var).unwrap());
    let var = lhs;
    for constraint in [LowerBound { var, bound: 10 }, DiffLe { lhs, rhs, bound: 0 }] {
        dom.add_constraint(constraint).unwrap();
    }
    let oct_report = verify_octagon_witness("oct_ok", "amount <= limit", &dom, &vars, true);
    assert!(oct_report.is_sound_agreement());
    assert_eq!(oct_report.compared_paths, 1);
    assert_eq!(oct_report.uncompared_paths, 0);
    assert_eq!(oct_report.verdicts, vec![AgreementVerdict::Agreed]);
}
