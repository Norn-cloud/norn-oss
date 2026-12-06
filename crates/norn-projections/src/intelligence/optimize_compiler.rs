//! Lower governed allocation records to the existing deterministic optimization solver.

use std::collections::{BTreeMap, BTreeSet};

use norn_ir::LawSeverity;
use serde::{Deserialize, Deserializer, Serialize, Serializer};

use crate::optimization::{
    ConstraintSense, CvarConstraint, LexicographicProblem, LexicographicStage, LinearConstraint,
    LinearObjective, LinearProgram, MilpProblem, OptimizationReceipt, PriorityTier, ScenarioDraw,
    SolveStatus, SolverConfig, VariableKind, evaluate_cvar_certificate, lower_cvar_into_milp,
    solve_lexicographic, solve_lp, solve_milp,
};

use super::{IntelligenceError, Receipt, Snapshot, finite, identifier, invalid, receipt, unique};

mod lowering;
use lowering::{Model, lower};

/// Half-open `TimeInterval` in the Cell's timestamp convention.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, Serialize)]
pub struct TimeInterval {
    pub start_ms: i64,
    pub end_ms: i64,
}

impl TimeInterval {
    fn valid(self) -> bool {
        self.start_ms < self.end_ms
    }

    fn covers(self, other: Self) -> bool {
        self.start_ms <= other.start_ms && self.end_ms >= other.end_ms
    }
}

/// A capacity-bearing Resource available during a declared working window.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Serialize)]
pub struct Resource {
    pub id: String,
    pub capacity: u32,
    pub window: TimeInterval,
    /// Cost of one allocation in a common currency and scale.
    pub allocation_cost_minor: i32,
}

/// A candidate Agent, matched through governed eligibility roles and windows.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Serialize)]
pub struct Agent {
    pub id: String,
    pub roles: BTreeSet<String>,
    pub window: TimeInterval,
}

/// A Commitment for simultaneous coverage during its declared interval.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Serialize)]
pub struct Commitment {
    pub id: String,
    pub window: TimeInterval,
    pub role: String,
    pub control_scope: String,
    pub resource_ids: BTreeSet<String>,
    pub resource_units_per_agent: u16,
    pub minimum_agents: u32,
    pub maximum_agents: u32,
}

/// Admitted linear fragments of a Law or non-compensatory Goal constraint.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Serialize)]
pub enum LawRule {
    MinimumCoverage {
        commitment_id: String,
        agents: u32,
    },
    SegregationOfDuties {
        first_role: String,
        second_role: String,
    },
    /// Error-severity rules outside the admitted subset block the solve.
    Unsupported {
        predicate: String,
    },
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Serialize)]
pub struct GoverningLaw {
    pub id: String,
    pub severity: LawSeverity,
    pub safety_non_compensatory: bool,
    pub rule: LawRule,
}

/// Objective over named structural metrics. Objectives in the same tier are
/// preemptive in ascending identity order.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Serialize)]
pub struct Goal {
    pub id: String,
    #[serde(
        serialize_with = "serialize_tier",
        deserialize_with = "deserialize_tier"
    )]
    pub tier: PriorityTier,
    pub metric: GoalMetric,
}

#[expect(
    clippy::trivially_copy_pass_by_ref,
    reason = "Serde passes fields by reference to custom serializers"
)]
fn serialize_tier<S: Serializer>(tier: &PriorityTier, serializer: S) -> Result<S::Ok, S::Error> {
    serializer.serialize_str(tier.as_str())
}

fn deserialize_tier<'de, D: Deserializer<'de>>(deserializer: D) -> Result<PriorityTier, D::Error> {
    let raw = String::deserialize(deserializer)?;
    match raw.as_str() {
        "constitutional_hard" => Ok(PriorityTier::ConstitutionalHard),
        "safety_harm_floor" => Ok(PriorityTier::SafetyHarmFloor),
        "legal_normative" => Ok(PriorityTier::LegalNormative),
        "strategic_mission" => Ok(PriorityTier::StrategicMission),
        "operational_target" => Ok(PriorityTier::OperationalTarget),
        other => Err(serde::de::Error::custom(format!(
            "unknown priority tier `{other}`"
        ))),
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Serialize)]
pub enum GoalMetric {
    MinimizeCost,
    MaximizeCoverage { commitment_id: String },
}

/// Loss coefficients over governed Resource identities, shared by every
/// eligible allocation of that resource in the scenario.
#[derive(Debug, Clone, PartialEq, Deserialize, Serialize)]
pub struct RiskDraw {
    pub id: String,
    pub probability: f64,
    pub loss_per_resource: BTreeMap<String, f64>,
    pub loss_offset: f64,
}

#[derive(Debug, Clone, PartialEq, Deserialize, Serialize)]
pub struct TailRisk {
    pub law_id: String,
    pub alpha_bps: u16,
    pub max_tail_loss: f64,
    pub scenarios: Vec<RiskDraw>,
}

/// Model-to-MILP input. Object and Law ids come from the governed decision scope.
#[derive(Debug, Clone, PartialEq, Deserialize, Serialize)]
pub struct Allocation {
    /// Currency of resource costs and scenario losses.
    pub currency: String,
    pub resources: Vec<Resource>,
    pub agents: Vec<Agent>,
    pub commitments: Vec<Commitment>,
    pub laws: Vec<GoverningLaw>,
    pub goals: Vec<Goal>,
    pub tail_risk: Option<TailRisk>,
}

/// Domain binding for a generated decision variable.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Assignment {
    pub commitment_id: String,
    pub agent_id: String,
    pub resource_id: String,
}

/// Ontology identities which generated a constraint or evidence-only variable.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub enum Binding {
    Resource(String),
    Agent(String),
    Commitment(String),
    Law(String),
}

/// Honesty diagnostics about admissibility, feasibility and safety.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub enum Diagnostic {
    UnsupportedHardLaw {
        law_id: String,
        predicate: String,
    },
    AdvisoryLaw {
        law_id: String,
    },
    SolveRefused {
        status: &'static str,
    },
    SafetyOverridesCost {
        law_ids: BTreeSet<String>,
        cost_with_floors_minor: f64,
        cost_without_floors_minor: f64,
    },
    SafetyCounterfactualUnavailable {
        status: &'static str,
    },
}

/// Lowering and solve evidence. Only a certified optimal result exposes a plan.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct OptimizationEvidence {
    #[serde(serialize_with = "serialize_optimization")]
    pub optimization: Option<OptimizationReceipt>,
    pub variable_bindings: BTreeMap<String, Assignment>,
    pub auxiliary_variable_bindings: BTreeMap<String, Binding>,
    pub constraint_bindings: BTreeMap<String, Binding>,
    pub selected_assignments: Vec<Assignment>,
    pub diagnostics: Vec<Diagnostic>,
}

#[expect(
    clippy::ref_option,
    reason = "Serde passes fields by reference to custom serializers"
)]
fn serialize_optimization<S: Serializer>(
    value: &Option<OptimizationReceipt>,
    serializer: S,
) -> Result<S::Ok, S::Error> {
    value
        .as_ref()
        .map(OptimizationReceipt::to_json)
        .serialize(serializer)
}

/// Deterministic receipt with the underlying optimization certificate and domain bindings.
pub type CompiledOptimizationReceipt = Receipt<OptimizationEvidence>;

/// Compile and solve an allocation with integer eligibility, non-overlap,
/// capacity, coverage, segregation, hard safety floors and optional tail risk.
pub fn project(
    snapshot: &Snapshot,
    input: &Allocation,
) -> Result<CompiledOptimizationReceipt, IntelligenceError> {
    let mut input = input.clone();
    sort_and_validate(&mut input)?;
    let mut diagnostics = Vec::new();
    let mut blocked = false;
    for law in &input.laws {
        if law.severity == LawSeverity::Warning && !law.safety_non_compensatory {
            diagnostics.push(Diagnostic::AdvisoryLaw {
                law_id: law.id.clone(),
            });
        } else if let LawRule::Unsupported { predicate } = &law.rule {
            blocked = true;
            diagnostics.push(Diagnostic::UnsupportedHardLaw {
                law_id: law.id.clone(),
                predicate: predicate.clone(),
            });
        }
    }

    let evidence = if blocked {
        OptimizationEvidence {
            optimization: None,
            variable_bindings: BTreeMap::new(),
            auxiliary_variable_bindings: BTreeMap::new(),
            constraint_bindings: BTreeMap::new(),
            selected_assignments: Vec::new(),
            diagnostics,
        }
    } else {
        solve(lower(&input)?, &input, diagnostics)?
    };
    receipt(
        b"norn.intelligence.optimization.v1\0",
        snapshot,
        &input,
        evidence,
    )
}

fn sort_and_validate(input: &mut Allocation) -> Result<(), IntelligenceError> {
    identifier(&input.currency)?;
    input.resources.sort_by(|a, b| a.id.cmp(&b.id));
    input.agents.sort_by(|a, b| a.id.cmp(&b.id));
    input.commitments.sort_by(|a, b| a.id.cmp(&b.id));
    input.laws.sort_by(|a, b| a.id.cmp(&b.id));
    input
        .goals
        .sort_by(|a, b| a.tier.cmp(&b.tier).then_with(|| a.id.cmp(&b.id)));
    unique(input.resources.iter().map(|item| item.id.as_str()))?;
    unique(input.agents.iter().map(|item| item.id.as_str()))?;
    unique(input.commitments.iter().map(|item| item.id.as_str()))?;
    unique(input.laws.iter().map(|item| item.id.as_str()))?;
    unique(input.goals.iter().map(|item| item.id.as_str()))?;
    if input.goals.is_empty() || input.commitments.is_empty() {
        return Err(invalid("at least one Goal and Commitment are required"));
    }
    if let Some(risk) = &mut input.tail_risk {
        identifier(&risk.law_id)?;
        if input.laws.iter().any(|law| law.id == risk.law_id) {
            return Err(invalid("tail-risk Law id duplicates an allocation Law id"));
        }
        finite(risk.max_tail_loss)?;
        risk.scenarios.sort_by(|a, b| a.id.cmp(&b.id));
        unique(risk.scenarios.iter().map(|item| item.id.as_str()))?;
        for draw in &risk.scenarios {
            finite(draw.probability)?;
            finite(draw.loss_offset)?;
            for (id, &loss) in &draw.loss_per_resource {
                finite(loss)?;
                if input
                    .resources
                    .binary_search_by(|resource| resource.id.cmp(id))
                    .is_err()
                {
                    return Err(invalid(format!(
                        "scenario {} references unknown Resource {id}",
                        draw.id
                    )));
                }
            }
        }
    }
    Ok(())
}

pub(super) fn solver_error(error: impl std::fmt::Display) -> IntelligenceError {
    IntelligenceError::Solver(error.to_string())
}

fn solve(
    mut model: Model,
    input: &Allocation,
    mut diagnostics: Vec<Diagnostic>,
) -> Result<OptimizationEvidence, IntelligenceError> {
    let mut auxiliary_variable_bindings = BTreeMap::new();
    let structural_rows = model.problem.constraints.len();
    let cvar = input
        .tail_risk
        .as_ref()
        .map(|risk| {
            let cvar = compile_risk(risk, &model.assignments);
            let start = model.problem.constraints.len();
            let aux = lower_cvar_into_milp(&mut model.problem, &cvar).map_err(solver_error)?;
            let binding = Binding::Law(risk.law_id.clone());
            auxiliary_variable_bindings.insert(aux.var_eta, binding.clone());
            auxiliary_variable_bindings.extend(
                aux.scenario_excess
                    .into_values()
                    .map(|id| (id, binding.clone())),
            );
            model.constraint_bindings.extend(
                model
                    .problem
                    .constraints
                    .iter()
                    .skip(start)
                    .map(|row| (row.name.clone(), binding.clone())),
            );
            Ok::<_, IntelligenceError>(cvar)
        })
        .transpose()?;

    let config = SolverConfig::default();
    let optimization = solve_model(&model.problem, &model.stages, cvar.as_ref(), &config)?;
    let mut selected_assignments = Vec::new();
    if optimization.status == SolveStatus::Optimal {
        verify_structural_rows(
            model.problem.constraints.iter().take(structural_rows),
            &optimization.solution,
        )?;
        selected_assignments = model
            .assignments
            .iter()
            .filter(|(id, _)| {
                optimization
                    .solution
                    .get(*id)
                    .is_some_and(|&value| value > 0.5)
            })
            .map(|(_, assignment)| assignment.clone())
            .collect();
        report_safety_override(&model, &config, &mut diagnostics)?;
    } else {
        diagnostics.push(Diagnostic::SolveRefused {
            status: optimization.status.as_str(),
        });
    }

    Ok(OptimizationEvidence {
        optimization: Some(optimization),
        variable_bindings: model.assignments,
        auxiliary_variable_bindings,
        constraint_bindings: model.constraint_bindings,
        selected_assignments,
        diagnostics,
    })
}

fn verify_structural_rows<'a>(
    rows: impl Iterator<Item = &'a LinearConstraint>,
    solution: &BTreeMap<String, f64>,
) -> Result<(), IntelligenceError> {
    for row in rows {
        let mut actual = 0.0;
        for (variable, coefficient) in &row.terms {
            let value = solution
                .get(variable)
                .ok_or_else(|| solver_error("incomplete assignment"))?;
            actual += if *value > 0.5 { *coefficient } else { 0.0 };
        }
        let order = finite(actual)?.total_cmp(&row.rhs);
        let satisfied = match row.sense {
            ConstraintSense::Le => !order.is_gt(),
            ConstraintSense::Ge => !order.is_lt(),
            ConstraintSense::Eq => order.is_eq(),
        };
        if !satisfied {
            return Err(solver_error(format!(
                "integral assignment violates {}",
                row.name
            )));
        }
    }
    Ok(())
}

fn compile_risk(risk: &TailRisk, assignments: &BTreeMap<String, Assignment>) -> CvarConstraint {
    let scenarios = risk
        .scenarios
        .iter()
        .enumerate()
        .map(|(index, draw)| ScenarioDraw {
            scenario_id: format!("scenario-{index}"),
            probability: draw.probability,
            coefficients: assignments
                .iter()
                .filter_map(|(id, assignment)| {
                    Some((
                        id.clone(),
                        *draw.loss_per_resource.get(&assignment.resource_id)?,
                    ))
                })
                .collect(),
            rhs: draw.loss_offset,
        })
        .collect();
    CvarConstraint {
        name: risk.law_id.clone(),
        alpha_bps: risk.alpha_bps,
        max_tail_loss: risk.max_tail_loss,
        scenarios,
    }
}

fn solve_model(
    problem: &MilpProblem,
    stages: &[LexicographicStage],
    cvar: Option<&CvarConstraint>,
    config: &SolverConfig,
) -> Result<OptimizationReceipt, IntelligenceError> {
    let certificate = |status, solution: &BTreeMap<String, f64>| {
        if status != SolveStatus::Optimal {
            return Ok(Vec::new());
        }
        for var in problem
            .variables
            .iter()
            .filter(|var| var.kind == VariableKind::Binary)
        {
            let integral = solution.get(&var.name).is_some_and(|value| {
                let bits = value.to_bits();
                bits == 0.0_f64.to_bits() || bits == 1.0_f64.to_bits()
            });
            if !integral {
                return Err(solver_error(
                    "optimal result contains an uncertified binary assignment",
                ));
            }
        }
        let Some(risk) = cvar else {
            return Ok(Vec::new());
        };
        let certificate = evaluate_cvar_certificate(risk, solution, config.feasibility_tolerance)
            .map_err(solver_error)?;
        if !certificate.satisfied {
            return Err(solver_error(
                "optimal assignment failed tail-risk verification",
            ));
        }
        Ok(vec![certificate])
    };
    if stages.len() == 1
        && stages
            .first()
            .is_some_and(|stage| stage.tier == PriorityTier::OperationalTarget)
    {
        if problem
            .variables
            .iter()
            .all(|variable| variable.kind == VariableKind::Continuous)
        {
            let lp = LinearProgram {
                variables: problem.variables.clone(),
                constraints: problem.constraints.clone(),
                objective: problem.objective.clone(),
            };
            let outcome = solve_lp(&lp, config).map_err(solver_error)?;
            let certificates = certificate(outcome.status, &outcome.solution)?;
            return OptimizationReceipt::from_lp_outcome(&lp, &outcome, None, certificates)
                .map_err(solver_error);
        }
        let outcome = solve_milp(problem, config).map_err(solver_error)?;
        let certificates = certificate(outcome.status, &outcome.solution)?;
        return OptimizationReceipt::from_milp_outcome(problem, &outcome, None, certificates)
            .map_err(solver_error);
    }
    let lexicographic = LexicographicProblem {
        variables: problem.variables.clone(),
        constraints: problem.constraints.clone(),
        stages: stages.to_vec(),
    };
    let outcome = solve_lexicographic(&lexicographic, config).map_err(solver_error)?;
    let certificates = certificate(outcome.status, &outcome.solution)?;
    OptimizationReceipt::from_lexicographic_outcome(&lexicographic, &outcome, None, certificates)
        .map_err(solver_error)
}

fn report_safety_override(
    model: &Model,
    config: &SolverConfig,
    diagnostics: &mut Vec<Diagnostic>,
) -> Result<(), IntelligenceError> {
    if model.safety_rows.is_empty() || !model.has_cost_goal {
        return Ok(());
    }

    let mut economic = model.problem.clone();
    economic.objective = LinearObjective::minimize(model.costs.clone());
    let with = solve_milp(&economic, config).map_err(solver_error)?;
    economic
        .constraints
        .retain(|row| !model.safety_rows.contains_key(&row.name));
    let without = solve_milp(&economic, config).map_err(solver_error)?;
    match (with.objective_value, without.objective_value) {
        (Some(with_floors), Some(without_floors))
            if with_floors.round() > without_floors.round() =>
        {
            diagnostics.push(Diagnostic::SafetyOverridesCost {
                law_ids: model.safety_rows.values().cloned().collect(),
                cost_with_floors_minor: with_floors,
                cost_without_floors_minor: without_floors,
            });
        }
        (Some(_), Some(_)) => (),
        (None, _) => diagnostics.push(Diagnostic::SafetyCounterfactualUnavailable {
            status: with.status.as_str(),
        }),
        (_, None) => diagnostics.push(Diagnostic::SafetyCounterfactualUnavailable {
            status: without.status.as_str(),
        }),
    }
    Ok(())
}
