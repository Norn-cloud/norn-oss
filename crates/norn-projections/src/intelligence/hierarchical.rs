//! Coordinate global allocations and local schedules through bounded commitments.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

use crate::optimization::SolveStatus;

use super::lp_builder::{LpBuilder, read_var, require_optimal};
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
    let global = lower(&plan.global, "global")?.solve_default()?;
    require_optimal(&global)?;
    let prices = dual_prices(&plan.global)?;
    let commitments = assemble_commitments(plan, &global, &prices)?;
    let mut local = lower(&plan.local, "local")?;
    add_bands(&mut local, plan, &commitments, false)?;
    let result = local.solve_default()?;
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

fn lower(model: &Model, label: &str) -> Result<LpBuilder, IntelligenceError> {
    let mut builder = LpBuilder::minimize();
    for (name, variable) in &model.variables {
        identifier(name)?;
        if name.starts_with("__norn:") {
            return Err(invalid("reserved decision name"));
        }
        if variable.min > variable.max {
            return Err(invalid("inverted decision bounds"));
        }
        builder.add_var(
            name,
            variable.min,
            variable.max,
            variable.integral,
            variable.coefficient,
        )?;
    }
    for (name, limit) in &model.limits {
        builder.add_le(
            format!("{label}:{name}"),
            limit
                .terms
                .iter()
                .map(|(id, &coefficient)| (id.as_str(), coefficient)),
            limit.max,
        );
    }
    Ok(builder)
}

fn dual_prices(model: &Model) -> Result<BTreeMap<String, f64>, IntelligenceError> {
    let mut dual = LpBuilder::maximize();
    let mut columns: BTreeMap<_, Vec<_>> = model
        .variables
        .keys()
        .map(|id| (id.as_str(), Vec::new()))
        .collect();
    for (index, limit) in model.limits.values().enumerate() {
        dual.add_continuous_unbounded(format!("row:{index}"), f64::NEG_INFINITY, 0.0, limit.max);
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
        dual.add_continuous_unbounded(&upper, f64::NEG_INFINITY, 0.0, variable.max);
        dual.add_continuous_unbounded(&lower, f64::NEG_INFINITY, 0.0, -variable.min);
        let mut terms: Vec<_> = columns
            .remove(id.as_str())
            .ok_or(IntelligenceError::Arithmetic)?
            .into_iter()
            .map(|(row, coefficient)| (format!("row:{row}"), coefficient))
            .collect();
        terms.extend([(upper, 1.0), (lower, -1.0)]);
        dual.add_eq(id, terms, variable.coefficient);
    }
    let outcome = dual.solve_default()?;
    require_optimal(&outcome)?;
    model
        .limits
        .keys()
        .enumerate()
        .map(|(index, id)| Ok((id.to_owned(), read_var(&outcome, &format!("row:{index}"))?)))
        .collect()
}

fn assemble_commitments(
    plan: &Plan,
    global: &crate::optimization::SolveOutcome,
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
            let target = read_var(global, &spec.global_variable)?;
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
    model: &mut LpBuilder,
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
                model.add_continuous_unbounded(&name, 0.0, f64::INFINITY, 1.0);
                terms.insert(name, -1.0);
            }
            model.add_le(format!("band:{side}:{id}"), terms, max);
        }
    }
    Ok(())
}

fn escalate(
    plan: &Plan,
    commitments: &BTreeMap<String, GlobalCommitment>,
) -> Result<LocalResult, IntelligenceError> {
    let mut model = lower(&plan.local, "local")?;
    model.clear_objective();
    add_bands(&mut model, plan, commitments, true)?;
    let optimum = model.solve_default()?;
    if optimum.status == SolveStatus::Infeasible {
        return Ok(LocalResult::InfeasibleWithoutCommitments);
    }
    require_optimal(&optimum)?;
    let mut changes = BTreeMap::new();
    for (id, band) in commitments {
        let lower_decrease = read_var(&optimum, &format!("__norn:lower:{id}"))?;
        let upper_increase = read_var(&optimum, &format!("__norn:upper:{id}"))?;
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
