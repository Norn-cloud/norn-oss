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
        let evidence = &report.evidence;
        verify_optimization(name, &evidence.optimization.evidence)?;
        verify_process_and_graph(name, evidence)?;
        verify_statistics(name, f64::from(expected_effect), evidence)?;
    }
    Ok(reports)
}

fn verify_empty_allocations(domains: &[Domain]) -> Result<(), IntelligenceError> {
    let source = domains
        .first()
        .ok_or_else(|| mismatch("suite", "allocation source"))?;
    let mut allocation = source.allocation.clone();
    allocation.laws.clear();
    allocation.tail_risk = None;
    for commitment in &mut allocation.commitments {
        commitment.minimum_agents = 0;
    }
    for goal in &mut allocation.goals {
        goal.tier = PriorityTier::OperationalTarget;
    }
    if let Some(goal) = allocation
        .goals
        .iter_mut()
        .find(|goal| goal.metric == GoalMetric::MinimizeCost)
    {
        "a-priority-cost".clone_into(&mut goal.id);
    }
    let same_tier = optimize_compiler::project(&source.snapshot, &allocation)?;
    allocation.agents.clear();
    allocation
        .goals
        .retain(|goal| goal.metric == GoalMetric::MinimizeCost);
    let no_candidates = optimize_compiler::project(&source.snapshot, &allocation)?;
    for result in [same_tier, no_candidates] {
        let evidence = result.evidence;
        if !evidence.selected_assignments.is_empty()
            || evidence
                .optimization
                .is_none_or(|solve| solve.status != crate::SolveStatus::Optimal)
        {
            return Err(mismatch("suite", "optional allocation"));
        }
    }
    Ok(())
}

fn mismatch(domain: &str, compiler: &str) -> IntelligenceError {
    invalid(format!(
        "{domain} differed from the planted {compiler} result"
    ))
}

fn verify_optimization(
    name: &str,
    planning: &optimize_compiler::OptimizationEvidence,
) -> Result<(), IntelligenceError> {
    let solve = planning
        .optimization
        .as_ref()
        .ok_or_else(|| mismatch(name, "optimization"))?;
    let risk_verified = match solve.cvar_certificates.as_slice() {
        [] => name == "collections",
        [certificate] => {
            name != "collections"
                && certificate.satisfied
                && certificate.scenario_count == 2
                && certificate.realized_cvar.to_bits() == 5.0_f64.to_bits()
        }
        _ => false,
    };
    if solve.objective_value.map(f64::to_bits) != Some(7.0_f64.to_bits())
        || solve.optimality_gap.map(f64::to_bits) != Some(0.0_f64.to_bits())
        || planning.selected_assignments.len() != 2
        || !risk_verified
        || !matches!(
            planning.diagnostics.as_slice(),
            [optimize_compiler::Diagnostic::SafetyOverridesCost { .. }]
        )
    {
        return Err(mismatch(name, "optimization"));
    }
    Ok(())
}

fn verify_process_and_graph(name: &str, evidence: &Compilers) -> Result<(), IntelligenceError> {
    let process = &evidence.process.evidence;
    let active = process
        .states
        .iter()
        .find(|state| state.state == "active")
        .ok_or_else(|| mismatch(name, "process"))?;
    let exact_edges = process
        .direct_follows
        .iter()
        .filter(|edge| edge.count == 2)
        .count();
    if exact_edges != 2
        || (active.p50_ms, active.p95_ms, active.reentries) != (Some(100), Some(100), 1)
        || active.wip.to_bits() != 0.25_f64.to_bits()
    {
        return Err(mismatch(name, "process"));
    }
    let graph = &evidence.blast_radius.evidence;
    let hops: BTreeSet<_> = graph.downstream.iter().map(|step| step.hops).collect();
    let path = graph
        .downstream
        .iter()
        .find(|step| step.hops == 2)
        .and_then(|step| graph.shortest_path(&step.object, Direction::Outgoing));
    if hops != BTreeSet::from([1, 2])
        || path.is_none_or(|path| path.link_ids != ["root-first", "first-second"])
        || graph.articulation_points.len() != 1
        || graph.cycle_components.len() != 1
    {
        return Err(mismatch(name, "blast radius"));
    }
    Ok(())
}

fn verify_statistics(
    name: &str,
    expected_effect: f64,
    evidence: &Compilers,
) -> Result<(), IntelligenceError> {
    let anomaly = &evidence.anomaly.evidence;
    let residuals = anomaly
        .residuals
        .iter()
        .map(|finding| finding.event_id.as_str());
    let windows = anomaly.structuring.iter().map(|item| {
        (
            item.first_event_id.as_str(),
            item.last_event_id.as_str(),
            item.event_count,
            item.amount_minor,
        )
    });
    if anomaly.benford.p_value.is_none_or(|value| value >= 0.01)
        || residuals.ne(["txn-2"])
        || windows.ne([("txn-0", "txn-1", 2, 110)])
    {
        return Err(mismatch(name, "anomaly"));
    }
    let variance = &evidence.variance.evidence;
    let effects = &variance.total;
    if (
        variance.denominator,
        effects.total_delta,
        effects.price,
        effects.volume,
        effects.mix,
    ) != (5, 255, 5, 240, 10)
    {
        return Err(mismatch(name, "variance"));
    }
    let causal = &evidence.causal.evidence;
    let placebo = causal
        .pre_trends
        .as_ref()
        .map(|estimate| estimate.treatment_effect.to_bits());
    if causal.effect.treatment_effect.to_bits() != expected_effect.to_bits()
        || causal.effect.inference.is_none()
        || placebo != Some(0.0_f64.to_bits())
    {
        return Err(mismatch(name, "causal"));
    }
    Ok(())
}

fn transitions(
    name: &str,
    objects: &[ObjectRef; 3],
) -> Result<Vec<ocel::Transition>, IntelligenceError> {
    let [root, first, second] = objects;
    [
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
    .collect()
}

fn domain(
    name: &str,
    primary: &str,
    linked: &str,
    currency: &str,
    effect: i32,
) -> Result<Domain, IntelligenceError> {
    let objects = [
        object(primary, "root"),
        object(linked, "first"),
        object(linked, "second"),
    ];
    let [root, first, second] = &objects;
    let transitions = transitions(name, &objects)?;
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
    let valued_events = valued_events(name, currency)?;
    let anomaly_policy = anomaly::AnomalyPolicy {
        law_id: "reporting-threshold".to_owned(),
        unit: currency.to_owned(),
        threshold_minor: 100,
        window_ms: 10,
        residual_z_threshold: 3.5,
    };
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
                .map(|risk| (&risk.law_id, risk.alpha_bps, risk.max_tail_loss)),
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
        slices: slices(currency),
        compliance_policy,
        compliance_events,
        deadlines,
        compliance_cutoff_ms: 400,
        experiment,
        observations,
    })
}

fn valued_events(
    name: &str,
    currency: &str,
) -> Result<Vec<anomaly::ValuedEvent>, IntelligenceError> {
    let mut valued_events = Vec::new();
    let planted = [(0, 60, Some(0.0)), (1, 50, Some(0.0)), (2, 100, Some(30.0))];
    let skewed = (10..130).map(|timestamp| (timestamp, 1000, None));
    for (timestamp_ms, amount_minor, residual) in planted.into_iter().chain(skewed) {
        let id = format!("txn-{timestamp_ms}");
        valued_events.push(anomaly::ValuedEvent {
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
        });
    }
    Ok(valued_events)
}

fn object(object_type: &str, object_id: &str) -> ObjectRef {
    ObjectRef {
        object_type: object_type.to_owned(),
        object_id: object_id.to_owned(),
    }
}

fn source_digest(domain: &str, fact: &impl serde::Serialize) -> Result<String, IntelligenceError> {
    digest(b"norn.intelligence.synthetic.v1\0", &(domain, fact))
}

fn allocation(name: &str, currency: &str) -> Result<Allocation, IntelligenceError> {
    let window = TimeInterval {
        start_ms: 0,
        end_ms: 100,
    };
    let resources = [("basic", 1, 2), ("reserve", 1, 5)]
        .into_iter()
        .map(|(id, capacity, allocation_cost_minor)| Resource {
            id: id.to_owned(),
            capacity,
            window,
            allocation_cost_minor,
        })
        .collect();
    let agents = [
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
    .collect();
    let commitments = vec![Commitment {
        id: "cover".to_owned(),
        window,
        role: "operator".to_owned(),
        control_scope: "case".to_owned(),
        resource_ids: BTreeSet::from(["basic".to_owned(), "reserve".to_owned()]),
        resource_units_per_agent: 1,
        minimum_agents: 1,
        maximum_agents: 2,
    }];
    let laws = vec![GoverningLaw {
        id: "minimum-safe-coverage".to_owned(),
        severity: LawSeverity::Error,
        safety_non_compensatory: true,
        rule: LawRule::MinimumCoverage {
            commitment_id: "cover".to_owned(),
            agents: 2,
        },
    }];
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
        goals.retain(|goal| goal.metric == GoalMetric::MinimizeCost);
    }
    Ok(Allocation {
        currency: currency.to_owned(),
        resources,
        agents,
        commitments,
        laws,
        goals,
        tail_risk: (name != "collections").then(forecast_risk).transpose()?,
    })
}

/// Intermittent reserve losses in minor units. The last observation is 1 instead
/// of 0, so the four seasonal errors are 0,0,0,1. Rank four gives 4 +/- 1.
/// Equal scenario weights are a stress assumption, not calibrated probabilities.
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
    let approval = compliance::EventKind::Approval {
        approved_action: "execute".to_owned(),
    };
    let execute = compliance::EventKind::Action {
        approval_event_id: Some("approve".to_owned()),
        commitment_id: Some("complete".to_owned()),
    };
    let events = [
        (1, 100, "approve", "reviewer", approval),
        (2, 200, "execute", "operator", execute),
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

fn slices(currency: &str) -> Vec<variance::Slice> {
    [("first", 10, 12, 2, 3), ("second", 20, 19, 3, 5)]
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
        .collect()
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
    let experiment = causal::Experiment {
        definition_id: definition_id.to_owned(),
        revision_ms: 20,
        period_ms: 10,
        observed_through_ms: 29,
        as_of_ms: 30,
        confidence_bps: 9500,
        cohorts,
    };
    (experiment, observations)
}
