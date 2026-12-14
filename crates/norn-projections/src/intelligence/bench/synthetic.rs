use std::collections::{BTreeMap, BTreeSet};

use norn_ir::LawSeverity;
use petgraph::Direction;

use crate::PriorityTier;

use super::super::{ObjectRef, Receipt, Snapshot, digest, invalid};
use super::{
    Compilers, Domain, IntelligenceError, anomaly, blast_radius, causal, compliance, ocel,
    optimize_compiler, prove_repeatable, variance,
};
use optimize_compiler::{
    Agent, Allocation, Commitment, Goal, GoalMetric, GoverningLaw, LawRule, Resource, RiskDraw,
    TailRisk, TimeInterval,
};

mod controls;

const DOMAINS: [(&str, &str, &str, &str, i32); 3] = [
    ("shift-scheduling", "WorkShift", "Worker", "USD", 4),
    ("procurement", "PurchaseOrder", "OrderLine", "EUR", 6),
    ("collections", "CollectionCase", "Invoice", "GBP", 8),
];

/// Three public synthetic domains with planted findings and known treatment
/// effects. All use the same record generator and compiler entry points.
pub fn synthetic_domains() -> Result<Vec<Domain>, IntelligenceError> {
    DOMAINS
        .into_iter()
        .map(|(name, primary, linked, currency, effect)| {
            domain(name, primary, linked, currency, effect)
        })
        .collect()
}

/// Compare each engine against planted outcomes and return the canonical reports.
pub fn prove_synthetic() -> Result<BTreeMap<String, Receipt<Compilers>>, IntelligenceError> {
    let domains = synthetic_domains()?;
    let reports = prove_repeatable(&domains)?;
    verify_empty_allocations(&domains)?;
    for (domain, (name, _, _, _, expected_effect)) in domains.iter().zip(DOMAINS) {
        let report = reports.get(name).ok_or_else(|| mismatch(name, "report"))?;
        controls::check(domain, report)?;
        let e = &report.evidence;
        verify_optimization(name, &e.optimization.evidence)?;
        verify_process_and_graph(name, e)?;
        verify_statistics(name, f64::from(expected_effect), e)?;
    }
    Ok(reports)
}

fn ensure(ok: bool, domain: &str, compiler: &str) -> Result<(), IntelligenceError> {
    if ok {
        Ok(())
    } else {
        Err(mismatch(domain, compiler))
    }
}

fn mismatch(domain: &str, compiler: &str) -> IntelligenceError {
    invalid(format!(
        "{domain} differed from the planted {compiler} result"
    ))
}

fn verify_empty_allocations(domains: &[Domain]) -> Result<(), IntelligenceError> {
    let source = domains
        .first()
        .ok_or_else(|| mismatch("suite", "allocation source"))?;
    let mut alloc = source.allocation.clone();
    alloc.laws.clear();
    alloc.tail_risk = None;
    for c in &mut alloc.commitments {
        c.minimum_agents = 0;
    }
    for g in &mut alloc.goals {
        g.tier = PriorityTier::OperationalTarget;
        if g.metric == GoalMetric::MinimizeCost {
            "a-priority-cost".clone_into(&mut g.id);
        }
    }
    let same_tier = optimize_compiler::project(&source.snapshot, &alloc)?;
    alloc.agents.clear();
    alloc.goals.retain(|g| g.metric == GoalMetric::MinimizeCost);
    let no_candidates = optimize_compiler::project(&source.snapshot, &alloc)?;
    for res in [same_tier, no_candidates] {
        let ev = res.evidence;
        ensure(
            ev.selected_assignments.is_empty()
                && ev
                    .optimization
                    .is_some_and(|s| s.status == crate::SolveStatus::Optimal),
            "suite",
            "optional allocation",
        )?;
    }
    Ok(())
}

fn verify_optimization(
    name: &str,
    planning: &optimize_compiler::OptimizationEvidence,
) -> Result<(), IntelligenceError> {
    let solve = planning
        .optimization
        .as_ref()
        .ok_or_else(|| mismatch(name, "optimization"))?;
    let risk_ok = match solve.cvar_certificates.as_slice() {
        [] => name == "collections",
        [cert] => {
            name != "collections"
                && cert.satisfied
                && cert.scenario_count == 2
                && cert.realized_cvar.to_bits() == 5.0_f64.to_bits()
        }
        _ => false,
    };
    ensure(
        solve.objective_value.map(f64::to_bits) == Some(7.0_f64.to_bits())
            && solve.optimality_gap.map(f64::to_bits) == Some(0.0_f64.to_bits())
            && planning.selected_assignments.len() == 2
            && risk_ok
            && matches!(
                planning.diagnostics.as_slice(),
                [optimize_compiler::Diagnostic::SafetyOverridesCost { .. }]
            ),
        name,
        "optimization",
    )
}

fn verify_process_and_graph(name: &str, evidence: &Compilers) -> Result<(), IntelligenceError> {
    let process = &evidence.process.evidence;
    let active = process
        .states
        .iter()
        .find(|s| s.state == "active")
        .ok_or_else(|| mismatch(name, "process"))?;
    let exact_edges = process
        .direct_follows
        .iter()
        .filter(|e| e.count == 2)
        .count();
    ensure(
        exact_edges == 2
            && (active.p50_ms, active.p95_ms, active.reentries) == (Some(100), Some(100), 1)
            && active.wip.to_bits() == 0.25_f64.to_bits(),
        name,
        "process",
    )?;
    let graph = &evidence.blast_radius.evidence;
    let hops: BTreeSet<_> = graph.downstream.iter().map(|s| s.hops).collect();
    let path = graph
        .downstream
        .iter()
        .find(|s| s.hops == 2)
        .and_then(|s| graph.shortest_path(&s.object, Direction::Outgoing));
    ensure(
        hops == BTreeSet::from([1, 2])
            && path.is_some_and(|p| p.link_ids == ["root-first", "first-second"])
            && graph.articulation_points.len() == 1
            && graph.cycle_components.len() == 1,
        name,
        "blast radius",
    )
}

fn verify_statistics(
    name: &str,
    expected_effect: f64,
    evidence: &Compilers,
) -> Result<(), IntelligenceError> {
    let a = &evidence.anomaly.evidence;
    let residuals = a.residuals.iter().map(|f| f.event_id.as_str());
    let windows = a.structuring.iter().map(|i| {
        (
            i.first_event_id.as_str(),
            i.last_event_id.as_str(),
            i.event_count,
            i.amount_minor,
        )
    });
    ensure(
        a.benford.p_value.is_some_and(|v| v < 0.01)
            && residuals.eq(["txn-2"])
            && windows.eq([("txn-0", "txn-1", 2, 110)]),
        name,
        "anomaly",
    )?;
    let v = &evidence.variance.evidence;
    let t = &v.total;
    ensure(
        (v.denominator, t.total_delta, t.price, t.volume, t.mix) == (5, 255, 5, 240, 10),
        name,
        "variance",
    )?;
    let c = &evidence.causal.evidence;
    let placebo = c.pre_trends.as_ref().map(|e| e.treatment_effect.to_bits());
    ensure(
        c.effect.treatment_effect.to_bits() == expected_effect.to_bits()
            && c.effect.inference.is_some()
            && placebo == Some(0.0_f64.to_bits()),
        name,
        "causal",
    )
}

fn process_and_anomaly(
    name: &str,
    objects: &[ObjectRef; 3],
    currency: &str,
) -> Result<
    (
        Vec<ocel::Transition>,
        Vec<anomaly::ValuedEvent>,
        anomaly::AnomalyPolicy,
    ),
    IntelligenceError,
> {
    let [root, first, second] = objects;
    let transitions = [
        (1, 100, "start", "new", "active"),
        (2, 200, "z-finish", "active", "done"),
        (3, 200, "a-reopen", "done", "active"),
    ]
    .into_iter()
    .map(|(ledger_order, timestamp_ms, activity, from, to)| {
        Ok(ocel::Transition {
            event_id: activity.to_owned(),
            timestamp_ms,
            ledger_order,
            activity: activity.to_owned(),
            actor: "operator".to_owned(),
            object: root.clone(),
            linked_objects: BTreeSet::from([first.clone(), second.clone()]),
            from_state: from.to_owned(),
            to_state: to.to_owned(),
            receipt_sha256: source_digest(
                name,
                &(
                    ledger_order,
                    timestamp_ms,
                    activity,
                    "operator",
                    objects,
                    from,
                    to,
                ),
            )?,
        })
    })
    .collect::<Result<Vec<_>, IntelligenceError>>()?;
    let valued_events = [(0, 60, Some(0.0)), (1, 50, Some(0.0)), (2, 100, Some(30.0))]
        .into_iter()
        .chain((10..130).map(|ts| (ts, 1000, None)))
        .map(|(timestamp_ms, amount_minor, residual)| {
            let id = format!("txn-{timestamp_ms}");
            Ok(anomaly::ValuedEvent {
                receipt_sha256: source_digest(
                    name,
                    &(
                        &id,
                        "counterparty",
                        timestamp_ms,
                        currency,
                        amount_minor,
                        residual,
                    ),
                )?,
                id,
                subject: "counterparty".to_owned(),
                timestamp_ms,
                unit: currency.to_owned(),
                amount_minor,
                residual,
            })
        })
        .collect::<Result<Vec<_>, IntelligenceError>>()?;
    let anomaly_policy = anomaly::AnomalyPolicy {
        law_id: "reporting-threshold".to_owned(),
        unit: currency.to_owned(),
        threshold_minor: 100,
        window_ms: 10,
        residual_z_threshold: 3.5,
    };
    Ok((transitions, valued_events, anomaly_policy))
}

fn domain(
    name: &str,
    primary: &str,
    linked: &str,
    currency: &str,
    effect: i32,
) -> Result<Domain, IntelligenceError> {
    let obj = |t: &str, id: &str| ObjectRef {
        object_type: t.to_owned(),
        object_id: id.to_owned(),
    };
    let objects = [
        obj(primary, "root"),
        obj(linked, "first"),
        obj(linked, "second"),
    ];
    let [root, first, second] = &objects;
    let (transitions, valued_events, anomaly_policy) =
        process_and_anomaly(name, &objects, currency)?;
    let nodes = objects
        .iter()
        .map(|object| blast_radius::Node {
            object: object.clone(),
            definition_id: object.object_type.clone(),
        })
        .collect();
    let links = [
        ("root-first", root, first),
        ("first-second", first, second),
        ("second-first", second, first),
    ]
    .into_iter()
    .map(|(id, prerequisite, dependent)| blast_radius::Link {
        id: id.to_owned(),
        link_type: "depends_on".to_owned(),
        prerequisite: prerequisite.clone(),
        dependent: dependent.clone(),
    })
    .collect();
    let (compliance_policy, compliance_events, deadlines) = compliance_fixture(name, root)?;
    let (experiment, observations) = causal_fixture(primary, effect);
    let allocation = allocation(name, currency)?;
    let definition_sha256 = digest(
        b"norn.intelligence.synthetic.policy.v1\0",
        &(
            name,
            primary,
            linked,
            currency,
            &allocation.laws,
            &allocation.goals,
            allocation
                .tail_risk
                .as_ref()
                .map(|r| (&r.law_id, r.alpha_bps, r.max_tail_loss)),
            &anomaly_policy,
            &compliance_policy,
        ),
    )?;
    Ok(Domain {
        name: name.to_owned(),
        snapshot: Snapshot {
            sequence: 10,
            definition_sha256,
        },
        allocation,
        transitions,
        process_window_ms: (0, 400),
        nodes,
        links,
        origin: blast_radius::Origin::Definition(primary.to_owned()),
        max_hops: 4,
        anomaly_policy,
        valued_events,
        slices: [("first", 10, 12, 2, 3), ("second", 20, 19, 3, 5)]
            .into_iter()
            .map(|(id, p0, p1, q0, q1)| variance::Slice {
                id: id.to_owned(),
                scope: variance::MeasureScope {
                    measure_id: "revenue".to_owned(),
                    currency: currency.to_owned(),
                    quantity_unit: "unit".to_owned(),
                },
                dimensions: BTreeMap::from([("line".to_owned(), id.to_owned())]),
                baseline_price: p0,
                actual_price: p1,
                baseline_quantity: q0,
                actual_quantity: q1,
            })
            .collect(),
        compliance_policy,
        compliance_events,
        deadlines,
        compliance_cutoff_ms: 400,
        experiment,
        observations,
    })
}

fn source_digest(domain: &str, fact: &impl serde::Serialize) -> Result<String, IntelligenceError> {
    digest(b"norn.intelligence.synthetic.v1\0", &(domain, fact))
}

fn allocation(name: &str, currency: &str) -> Result<Allocation, IntelligenceError> {
    let window = TimeInterval {
        start_ms: 0,
        end_ms: 100,
    };
    let mut goals = vec![
        Goal {
            id: "coverage".to_owned(),
            tier: PriorityTier::SafetyHarmFloor,
            metric: GoalMetric::MaximizeCoverage {
                commitment_id: "cover".to_owned(),
            },
        },
        Goal {
            id: "cost".to_owned(),
            tier: PriorityTier::OperationalTarget,
            metric: GoalMetric::MinimizeCost,
        },
    ];
    if name != "shift-scheduling" {
        goals.retain(|g| g.metric == GoalMetric::MinimizeCost);
    }
    Ok(Allocation {
        currency: currency.to_owned(),
        resources: [("basic", 1, 2), ("reserve", 1, 5)]
            .into_iter()
            .map(|(id, capacity, allocation_cost_minor)| Resource {
                id: id.to_owned(),
                capacity,
                window,
                allocation_cost_minor,
            })
            .collect(),
        agents: [
            ("alice", "operator"),
            ("bob", "operator"),
            ("cara", "approver"),
        ]
        .into_iter()
        .map(|(id, role)| Agent {
            id: id.to_owned(),
            roles: BTreeSet::from([role.to_owned()]),
            window,
        })
        .collect(),
        commitments: vec![Commitment {
            id: "cover".to_owned(),
            window,
            role: "operator".to_owned(),
            control_scope: "case".to_owned(),
            resource_ids: BTreeSet::from(["basic".to_owned(), "reserve".to_owned()]),
            resource_units_per_agent: 1,
            minimum_agents: 1,
            maximum_agents: 2,
        }],
        laws: vec![GoverningLaw {
            id: "minimum-safe-coverage".to_owned(),
            severity: LawSeverity::Error,
            safety_non_compensatory: true,
            rule: LawRule::MinimumCoverage {
                commitment_id: "cover".to_owned(),
                agents: 2,
            },
        }],
        goals,
        tail_risk: (name != "collections").then(forecast_risk).transpose()?,
    })
}

/// Intermittent reserve losses in minor units. The last observation is 1 instead
/// of 0, so the four seasonal errors are 0,0,0,1. Rank four gives 4 +/- 1.
fn forecast_risk() -> Result<TailRisk, IntelligenceError> {
    use crate::{ColumnarSeriesView, NumericColumn, TournamentConfig, forecast_from_columnar};
    let times = [0, 1, 2, 3, 4, 5, 6, 7, 8, 9];
    let loss = NumericColumn::Decimal {
        values: &[4, 0, 4, 0, 4, 0, 4, 0, 4, 1],
        scale: 0,
    };
    let config = TournamentConfig {
        season_length: 2,
        knowledge_cutoff: Some(9),
        ..TournamentConfig::default()
    };
    let forecast = ColumnarSeriesView::new(&times, &times, loss, &[false; 10], BTreeSet::new())
        .and_then(|series| forecast_from_columnar(&series, &config, 0.2))
        .map_err(|error| invalid(error.to_string()))?;
    let [interval] = forecast.intervals.as_slice() else {
        return Err(mismatch("reserve", "horizon"));
    };
    if [interval.lower, interval.point_forecast, interval.upper].map(f64::to_bits)
        != [3.0, 4.0, 5.0].map(f64::to_bits)
    {
        return Err(invalid(format!(
            "unexpected reserve forecast: {interval:?}"
        )));
    }
    Ok(TailRisk {
        law_id: "risk-limit".to_owned(),
        alpha_bps: 9_000,
        max_tail_loss: 5.0,
        scenarios: [("lower", interval.lower), ("upper", interval.upper)]
            .into_iter()
            .map(|(side, loss)| RiskDraw {
                id: format!("{side}-{}", forecast.input_sha256),
                probability: 0.5,
                loss_per_resource: BTreeMap::from([("reserve".to_owned(), loss)]),
                loss_offset: 0.0,
            })
            .collect(),
    })
}

fn compliance_fixture(
    name: &str,
    object: &ObjectRef,
) -> Result<
    (
        compliance::Policy,
        Vec<compliance::Event>,
        Vec<compliance::Deadline>,
    ),
    IntelligenceError,
> {
    let policy = compliance::Policy {
        id: "dual-control".to_owned(),
        segregation_of_duties: BTreeSet::from([("approve".to_owned(), "execute".to_owned())]),
        privileged_actions: BTreeMap::from([("execute".to_owned(), "approve".to_owned())]),
    };
    let events = [
        (
            1,
            100,
            "approve",
            "reviewer",
            compliance::EventKind::Approval {
                approved_action: "execute".to_owned(),
            },
        ),
        (
            2,
            200,
            "execute",
            "operator",
            compliance::EventKind::Action {
                approval_event_id: Some("approve".to_owned()),
                commitment_id: Some("complete".to_owned()),
            },
        ),
    ]
    .into_iter()
    .map(|(sequence, timestamp_ms, action, actor, kind)| {
        Ok(compliance::Event {
            id: action.to_owned(),
            sequence,
            timestamp_ms,
            object: object.clone(),
            actor: actor.to_owned(),
            action: action.to_owned(),
            receipt_sha256: source_digest(
                name,
                &(sequence, timestamp_ms, action, actor, object, &kind),
            )?,
            kind,
        })
    })
    .collect::<Result<_, IntelligenceError>>()?;
    let deadlines = vec![compliance::Deadline {
        commitment_id: "complete".to_owned(),
        object: object.clone(),
        action: "execute".to_owned(),
        opened_ms: 100,
        due_ms: 250,
    }];
    Ok((policy, events, deadlines))
}

#[expect(
    clippy::arithmetic_side_effects,
    reason = "bounded synthetic inputs plant controlled within-cohort variation and an exact treatment effect"
)]
fn causal_fixture(
    definition_id: &str,
    effect: i32,
) -> (causal::Experiment, Vec<causal::Observation>) {
    let mut cohorts = BTreeMap::new();
    let mut observations = Vec::new();
    for (name, cohort, treatment) in [
        ("treatment", causal::Cohort::Treated, effect),
        ("control", causal::Cohort::Control, 0),
    ] {
        for unit in 0..4 {
            let unit_id = format!("{name}-{unit}");
            cohorts.insert(unit_id.clone(), cohort);
            for (observed_at_ms, outcome) in
                [(0, 5), (10, 5 + unit), (20, 6 + 2 * unit + treatment)]
            {
                observations.push(causal::Observation {
                    unit_id: unit_id.clone(),
                    observed_at_ms,
                    recorded_at_ms: observed_at_ms,
                    outcome: f64::from(outcome),
                });
            }
        }
    }
    observations.push(causal::Observation {
        unit_id: "treatment-0".to_owned(),
        observed_at_ms: 20,
        recorded_at_ms: 40,
        outcome: 1000.0,
    });
    (
        causal::Experiment {
            definition_id: definition_id.to_owned(),
            revision_ms: 20,
            period_ms: 10,
            observed_through_ms: 29,
            as_of_ms: 30,
            confidence_bps: 9500,
            cohorts,
        },
        observations,
    )
}
