//! Coordinate global allocations and local schedules through bounded commitments.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

use crate::optimization::{
    DecisionVariable, LinearConstraint, LinearObjective, MilpProblem, SolveOutcome, SolveStatus,
    SolverConfig, solve_milp,
};

use super::{IntelligenceError, Receipt, Snapshot, finite, identifier, invalid, receipt, unique};

/// Bounded variable in a minimization model.
#[derive(Debug, Clone, Copy, PartialEq, Deserialize, Serialize)]
pub struct Variable {
    pub min: f64,
    pub max: f64,
    pub coefficient: f64,
    pub integral: bool,
}

/// An upper bound over a linear expression.
#[derive(Debug, Clone, PartialEq, Deserialize, Serialize)]
pub struct UpperBound {
    pub terms: BTreeMap<String, f64>,
    pub max: f64,
}

/// A supply allocation or site scheduling model.
#[derive(Debug, Clone, PartialEq, Deserialize, Serialize)]
pub struct Model {
    pub variables: BTreeMap<String, Variable>,
    pub limits: BTreeMap<String, UpperBound>,
}

/// Bind a global allocation and an LP marginal price to one site's decision.
#[derive(Debug, Clone, PartialEq, Deserialize, Serialize)]
pub struct CommitmentSpec {
    pub global_variable: String,
    pub local_variable: String,
    pub price_constraint: String,
    pub downward_variance: f64,
    pub upward_variance: f64,
}

/// A local decision interval around a solved global target.
#[derive(Debug, Clone, Copy, PartialEq, Serialize)]
pub struct GlobalCommitment {
    pub target: f64,
    pub min: f64,
    pub max: f64,
    /// Change to the minimized LP objective per unit increase to the price row RHS.
    pub shadow_price: f64,
}

/// An immutable proposal binding to a fork and its declared approval route.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Serialize)]
pub struct EscalationScope {
    pub fork_world: String,
    pub approval_route: String,
}

/// Exact bound changes in the minimum-total-relaxation solution.
#[derive(Debug, Clone, Copy, PartialEq, Serialize)]
pub struct Relaxation {
    pub lower_decrease: f64,
    pub upper_increase: f64,
    /// Magnitude of the LP marginal impact, assuming one-for-one use of the shared row.
    pub estimated_impact: f64,
}

/// Coordinated optimization inputs for one site.
#[derive(Debug, Clone, PartialEq, Deserialize, Serialize)]
pub struct Plan {
    pub global: Model,
    pub local: Model,
    pub commitments: BTreeMap<String, CommitmentSpec>,
    pub escalation: EscalationScope,
}

/// Local result or governed proposal. Infeasibility can remain after dropping every band.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub enum LocalResult {
    Schedule(BTreeMap<String, f64>),
    Escalation {
        scope: EscalationScope,
        changes: BTreeMap<String, Relaxation>,
    },
    InfeasibleWithoutCommitments,
}

/// Global allocation, LP sensitivity certificate, and the site's result.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Analysis {
    pub commitments: BTreeMap<String, GlobalCommitment>,
    pub shared_shadow_prices: BTreeMap<String, f64>,
    pub local: LocalResult,
}

/// Solve both models and propose minimum total band expansion when necessary.
pub fn project(snapshot: &Snapshot, plan: &Plan) -> Result<Receipt<Analysis>, IntelligenceError> {
    identifier(&plan.escalation.fork_world)?;
    identifier(&plan.escalation.approval_route)?;
    if plan.escalation.fork_world == "main" || plan.commitments.is_empty() {
        return Err(invalid(
            "hierarchical optimization requires commitments and an escalation fork",
        ));
    }
    let global = solve(&lower(&plan.global, "global")?)?;
    require_optimal(&global)?;
    let prices = dual_prices(&plan.global)?;
    let commitments = assemble_commitments(plan, &global, &prices)?;
    let mut local = lower(&plan.local, "local")?;
    add_bands(&mut local, plan, &commitments, false)?;
    let result = solve(&local)?;
    let local = if result.status == SolveStatus::Infeasible {
        escalate(plan, &commitments)?
    } else {
        require_optimal(&result)?;
        LocalResult::Schedule(result.solution)
    };
    receipt(
        b"norn.intelligence.hierarchical.v1\0",
        snapshot,
        plan,
        Analysis {
            commitments,
            shared_shadow_prices: prices,
            local,
        },
    )
}

fn lower(model: &Model, label: &str) -> Result<MilpProblem, IntelligenceError> {
    let mut objective = BTreeMap::new();
    let mut variables = Vec::new();
    for (name, variable) in &model.variables {
        identifier(name)?;
        if name.starts_with("__norn:") {
            return Err(invalid("reserved decision name"));
        }
        let (min, max) = (finite(variable.min)?, finite(variable.max)?);
        if min > max {
            return Err(invalid("inverted decision bounds"));
        }
        let decision = if variable.integral {
            DecisionVariable::integer(name, min, max)
        } else {
            DecisionVariable::continuous(name, min, max)
        };
        variables.push(decision);
        objective.insert(name.to_owned(), finite(variable.coefficient)?);
    }
    let constraints = model.limits.iter().map(|(name, limit)| {
        LinearConstraint::le(
            format!("{label}:{name}"),
            limit
                .terms
                .iter()
                .map(|(id, &coefficient)| (id.as_str(), coefficient)),
            limit.max,
        )
    });
    Ok(MilpProblem {
        variables,
        constraints: constraints.collect(),
        objective: LinearObjective::minimize(objective),
    })
}

fn solve(model: &MilpProblem) -> Result<SolveOutcome, IntelligenceError> {
    solve_milp(model, &SolverConfig::default())
        .map_err(|error| IntelligenceError::Solver(error.to_string()))
}

fn require_optimal(result: &SolveOutcome) -> Result<(), IntelligenceError> {
    if result.status == SolveStatus::Optimal {
        Ok(())
    } else {
        Err(IntelligenceError::Solver(result.status.as_str().to_owned()))
    }
}

fn dual_prices(model: &Model) -> Result<BTreeMap<String, f64>, IntelligenceError> {
    let mut dual = MilpProblem {
        variables: Vec::new(),
        constraints: Vec::new(),
        objective: LinearObjective::maximize(BTreeMap::<String, f64>::new()),
    };
    let mut columns: BTreeMap<_, Vec<_>> = model
        .variables
        .keys()
        .map(|id| (id.as_str(), Vec::new()))
        .collect();
    for (index, limit) in model.limits.values().enumerate() {
        let row = format!("row:{index}");
        add_dual_variable(&mut dual, &row, limit.max);
        for (variable, &coefficient) in &limit.terms {
            columns
                .get_mut(variable.as_str())
                .ok_or_else(|| invalid("unknown global variable"))?
                .push((index, coefficient));
        }
    }
    for (index, (id, variable)) in model.variables.iter().enumerate() {
        let upper = format!("upper:{index}");
        let lower = format!("lower:{index}");
        add_dual_variable(&mut dual, &upper, variable.max);
        add_dual_variable(&mut dual, &lower, -variable.min);
        let mut terms: Vec<_> = columns
            .remove(id.as_str())
            .ok_or(IntelligenceError::Arithmetic)?
            .into_iter()
            .map(|(row, coefficient)| (format!("row:{row}"), coefficient))
            .collect();
        terms.extend([(upper, 1.0), (lower, -1.0)]);
        dual.constraints
            .push(LinearConstraint::equal(id, terms, variable.coefficient));
    }
    let outcome = solve(&dual)?;
    require_optimal(&outcome)?;
    model
        .limits
        .keys()
        .enumerate()
        .map(|(index, id)| {
            let price = read(&outcome, &format!("row:{index}"))?;
            Ok((id.to_owned(), price))
        })
        .collect()
}

fn add_dual_variable(model: &mut MilpProblem, name: &str, rhs: f64) {
    model
        .variables
        .push(DecisionVariable::continuous(name, f64::NEG_INFINITY, 0.0));
    model.objective.terms.insert(name.to_owned(), rhs);
}

fn read(outcome: &SolveOutcome, variable: &str) -> Result<f64, IntelligenceError> {
    outcome
        .solution
        .get(variable)
        .copied()
        .ok_or(IntelligenceError::Arithmetic)
}

fn assemble_commitments(
    plan: &Plan,
    global: &SolveOutcome,
    prices: &BTreeMap<String, f64>,
) -> Result<BTreeMap<String, GlobalCommitment>, IntelligenceError> {
    unique(
        plan.commitments
            .values()
            .map(|spec| spec.local_variable.as_str()),
    )?;
    plan.commitments
        .iter()
        .map(|(id, spec)| {
            identifier(id)?;
            let target = read(global, &spec.global_variable)?;
            if spec.downward_variance < 0.0
                || spec.upward_variance < 0.0
                || !plan.local.variables.contains_key(&spec.local_variable)
            {
                return Err(invalid("invalid local commitment or variance band"));
            }
            let shadow_price = *prices
                .get(&spec.price_constraint)
                .ok_or_else(|| invalid("unknown global price constraint"))?;
            Ok((
                id.to_owned(),
                GlobalCommitment {
                    target,
                    min: finite(target - spec.downward_variance)?,
                    max: finite(target + spec.upward_variance)?,
                    shadow_price,
                },
            ))
        })
        .collect()
}

fn add_bands(
    model: &mut MilpProblem,
    plan: &Plan,
    commitments: &BTreeMap<String, GlobalCommitment>,
    relax: bool,
) -> Result<(), IntelligenceError> {
    for (id, band) in commitments {
        let variable = &plan
            .commitments
            .get(id)
            .ok_or(IntelligenceError::Arithmetic)?
            .local_variable;
        for (side, sign, max) in [("lower", -1.0, -band.min), ("upper", 1.0, band.max)] {
            let name = format!("__norn:{side}:{id}");
            let mut terms = BTreeMap::from([(variable.to_owned(), sign)]);
            if relax {
                model
                    .variables
                    .push(DecisionVariable::continuous(&name, 0.0, f64::INFINITY));
                model.objective.terms.insert(name, 1.0);
                terms.insert(format!("__norn:{side}:{id}"), -1.0);
            }
            model.constraints.push(LinearConstraint::le(
                format!("band:{side}:{id}"),
                terms,
                max,
            ));
        }
    }
    Ok(())
}

fn escalate(
    plan: &Plan,
    commitments: &BTreeMap<String, GlobalCommitment>,
) -> Result<LocalResult, IntelligenceError> {
    let mut model = lower(&plan.local, "local")?;
    model.objective.terms.clear();
    add_bands(&mut model, plan, commitments, true)?;
    let optimum = solve(&model)?;
    if optimum.status == SolveStatus::Infeasible {
        return Ok(LocalResult::InfeasibleWithoutCommitments);
    }
    require_optimal(&optimum)?;
    let mut changes = BTreeMap::new();
    for (id, band) in commitments {
        let lower_decrease = read(&optimum, &format!("__norn:lower:{id}"))?;
        let upper_increase = read(&optimum, &format!("__norn:upper:{id}"))?;
        if lower_decrease > 0.0 || upper_increase > 0.0 {
            changes.insert(
                id.to_owned(),
                Relaxation {
                    lower_decrease,
                    upper_increase,
                    estimated_impact: finite(
                        (lower_decrease + upper_increase) * band.shadow_price.abs(),
                    )?,
                },
            );
        }
    }
    Ok(LocalResult::Escalation {
        scope: plan.escalation.clone(),
        changes,
    })
}
