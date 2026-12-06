//! Deterministic equivalent for shared commitments and scenario-specific recourse.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

use crate::optimization::{
    DecisionVariable, LinearConstraint, LinearObjective, MilpProblem, SolverConfig, solve_milp,
};

use super::{IntelligenceError, Receipt, Snapshot, finite, identifier, invalid, receipt};

const PROBABILITY_SCALE: u32 = 10_000;

/// Bounded decision and its objective coefficient.
#[derive(Debug, Clone, Copy, PartialEq, Deserialize, Serialize)]
pub struct Decision {
    pub min: f64,
    pub max: f64,
    pub coefficient: f64,
    pub integral: bool,
}

/// A named upper bound over the scenario's first- and second-stage decisions.
#[derive(Debug, Clone, PartialEq, Deserialize, Serialize)]
pub struct Limit {
    pub terms: BTreeMap<String, f64>,
    pub max: f64,
    /// All chance-bounded rows in one scenario share its violation indicator.
    pub chance_bounded: bool,
}

/// Second-stage decisions and constraints conditional on a scenario.
#[derive(Debug, Clone, PartialEq, Deserialize, Serialize)]
pub struct Scenario {
    pub probability_bps: u16,
    pub second_stage: BTreeMap<String, Decision>,
    pub limits: BTreeMap<String, Limit>,
}

/// The weighted recourse problem and the joint probability of permitted violation.
#[derive(Debug, Clone, PartialEq, Deserialize, Serialize)]
pub struct Plan {
    pub first_stage: BTreeMap<String, Decision>,
    pub scenarios: BTreeMap<String, Scenario>,
    pub violation_budget_bps: u16,
}

/// Optimizer status and allocations keyed by original decision and scenario identities.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Solution {
    pub status: &'static str,
    pub objective: Option<f64>,
    pub first_stage: BTreeMap<String, f64>,
    pub second_stage: BTreeMap<String, BTreeMap<String, f64>>,
}

type Decisions<'a> = BTreeMap<&'a str, (String, Decision)>;

/// Solve using the shared deterministic LP/MILP backend.
pub fn project(snapshot: &Snapshot, plan: &Plan) -> Result<Receipt<Solution>, IntelligenceError> {
    let Lowered {
        model,
        first_stage,
        second_stage,
    } = lower(plan)?;
    let result = solve_milp(&model, &SolverConfig::default())
        .map_err(|error| IntelligenceError::Solver(error.to_string()))?;
    let read = |decisions: Decisions<'_>| {
        decisions
            .into_iter()
            .filter_map(|(id, (name, _))| Some((id.to_owned(), *result.solution.get(&name)?)))
            .collect()
    };
    let solution = Solution {
        status: result.status.as_str(),
        objective: result.objective_value,
        first_stage: read(first_stage),
        second_stage: second_stage
            .into_iter()
            .map(|(id, decisions)| (id.to_owned(), read(decisions)))
            .collect(),
    };
    receipt(
        b"norn.intelligence.stochastic.v1\0",
        snapshot,
        plan,
        solution,
    )
}

struct Lowered<'a> {
    model: MilpProblem,
    first_stage: Decisions<'a>,
    second_stage: BTreeMap<&'a str, Decisions<'a>>,
}

fn lower(plan: &Plan) -> Result<Lowered<'_>, IntelligenceError> {
    let total = plan.scenarios.values().try_fold(0_u32, |sum, scenario| {
        sum.checked_add(u32::from(scenario.probability_bps))
    });
    if total != Some(PROBABILITY_SCALE) || u32::from(plan.violation_budget_bps) > PROBABILITY_SCALE
    {
        return Err(invalid(
            "invalid scenario probabilities or violation budget",
        ));
    }
    let mut model = MilpProblem {
        variables: Vec::new(),
        constraints: Vec::new(),
        objective: LinearObjective::minimize(BTreeMap::<String, f64>::new()),
    };
    let first_stage = add_decisions(&mut model, &plan.first_stage, "commit", 1.0)?;
    let mut second_stage = BTreeMap::new();
    let mut indicators = BTreeMap::new();
    for (index, (id, scenario)) in plan.scenarios.iter().enumerate() {
        identifier(id)?;
        if scenario.probability_bps == 0 {
            return Err(invalid("scenario probability must be positive"));
        }
        let prefix = format!("recourse:{index}");
        let weight = f64::from(scenario.probability_bps) / f64::from(PROBABILITY_SCALE);
        let recourse = add_decisions(&mut model, &scenario.second_stage, &prefix, weight)?;
        if recourse.keys().any(|id| first_stage.contains_key(id)) {
            return Err(invalid("recourse decision shadows a commitment"));
        }
        let indicator = format!("violation:{index}");
        let relaxed = plan.violation_budget_bps >= scenario.probability_bps
            && scenario.limits.values().any(|limit| limit.chance_bounded);
        let constraints = scenario.limits.iter().map(|(id, limit)| {
            lower_limit(
                format!("{prefix}:{id}"),
                limit,
                &first_stage,
                &recourse,
                relaxed.then_some(indicator.as_str()),
            )
        });
        model
            .constraints
            .extend(constraints.collect::<Result<Vec<_>, _>>()?);
        if relaxed {
            model.variables.push(DecisionVariable::binary(&indicator));
            indicators.insert(indicator, f64::from(scenario.probability_bps));
        }
        second_stage.insert(id.as_str(), recourse);
    }
    if !indicators.is_empty() {
        model.constraints.push(LinearConstraint::le(
            "violation_budget",
            indicators,
            f64::from(plan.violation_budget_bps),
        ));
    }
    Ok(Lowered {
        model,
        first_stage,
        second_stage,
    })
}

fn add_decisions<'a>(
    model: &mut MilpProblem,
    decisions: &'a BTreeMap<String, Decision>,
    prefix: &str,
    weight: f64,
) -> Result<Decisions<'a>, IntelligenceError> {
    decisions
        .iter()
        .map(|(id, &decision)| {
            identifier(id)?;
            let name = format!("{prefix}:{id}");
            let variable = if decision.integral {
                DecisionVariable::integer(&name, finite(decision.min)?, finite(decision.max)?)
            } else {
                DecisionVariable::continuous(&name, finite(decision.min)?, finite(decision.max)?)
            };
            model.objective.terms.insert(
                format!("{prefix}:{id}"),
                finite(finite(decision.coefficient)? * weight)?,
            );
            model.variables.push(variable);
            Ok((id.as_str(), (name, decision)))
        })
        .collect()
}

fn lower_limit(
    name: String,
    limit: &Limit,
    first_stage: &Decisions<'_>,
    recourse: &Decisions<'_>,
    indicator: Option<&str>,
) -> Result<LinearConstraint, IntelligenceError> {
    let mut terms = BTreeMap::new();
    let mut upper = 0.0;
    for (id, &coefficient) in &limit.terms {
        let (variable, decision) = first_stage
            .get(id.as_str())
            .or_else(|| recourse.get(id.as_str()))
            .ok_or_else(|| invalid(format!("undeclared decision {id}")))?;
        terms.insert(variable.to_owned(), finite(coefficient)?);
        if limit.chance_bounded && indicator.is_some() {
            let at_min = finite(decision.min * coefficient)?;
            let at_max = finite(decision.max * coefficient)?;
            upper = finite(upper + at_min.max(at_max))?;
        }
    }
    let max = finite(limit.max)?;
    if let Some(indicator) = indicator.filter(|_| limit.chance_bounded) {
        terms.insert(indicator.to_owned(), -finite(upper - max)?.max(0.0));
    }
    Ok(LinearConstraint::le(name, terms, max))
}
