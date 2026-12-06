//! Bridge from compiled [`OptimizationProblemSpec`] goal programs to executable
//! [`LexicographicProblem`] instances, plus deterministic canonical JSON
//! serialization for problem hashing.

use std::collections::{BTreeMap, BTreeSet};

use norn_ir::JsonValue;
use norn_ir::canonical::domain_hash_hex;

use super::solver::normalize_float;
use super::solver::{
    DecisionVariable, LexicographicOutcome, LexicographicProblem, LexicographicStage,
    LinearConstraint, LinearObjective, ObjectiveSense, SolveError, SolverConfig, VariableKind,
    solve_lexicographic,
};
use super::{GoalObjectiveDecl, LexicographicTier, OptimizationDirection, OptimizationProblemSpec};

const PROBLEM_HASH_DOMAIN: &[u8] = b"norn.optimization-problem.v1\0";

/// Bridge an [`OptimizationProblemSpec`] (compiled by
/// [`super::compile_optimization_problem`]) into an executable
/// [`LexicographicProblem`].
///
/// Extra linear coupling constraints (such as budgets, capacity equations, or
/// lowered `CVaR` constraints) and variable integrality kinds may be supplied
/// alongside the compiled goal spec.
pub fn lower_spec_to_lexicographic(
    spec: &OptimizationProblemSpec,
    extra_constraints: &[LinearConstraint],
    variable_kinds: &BTreeMap<String, VariableKind>,
) -> Result<LexicographicProblem, SolveError> {
    let mut var_names: BTreeSet<String> = spec.decision_variables.iter().cloned().collect();
    for constraint in extra_constraints {
        for var in constraint.terms.keys() {
            var_names.insert(var.clone());
        }
    }

    let mut lower_bounds: BTreeMap<String, f64> = BTreeMap::new();
    let mut upper_bounds: BTreeMap<String, f64> = BTreeMap::new();
    let mut constraints = extra_constraints.to_vec();

    for hard in &spec.hard_constraints {
        let Some(metric) = hard.metric_expr.as_deref() else {
            continue;
        };
        let norm = normalize_metric_name(metric);
        if norm.is_empty() {
            continue;
        }
        var_names.insert(norm.clone());
        if let Some(lo) = hard.bounds.lower_bound {
            let val = i128_to_f64(lo)?;
            lower_bounds
                .entry(norm.clone())
                .and_modify(|cur| *cur = cur.max(val))
                .or_insert(val);
        }
        if let Some(hi) = hard.bounds.upper_bound {
            let val = i128_to_f64(hi)?;
            upper_bounds
                .entry(norm)
                .and_modify(|cur| *cur = cur.min(val))
                .or_insert(val);
        }
    }

    let mut variables: Vec<DecisionVariable> = Vec::with_capacity(var_names.len());
    for name in &var_names {
        let kind = variable_kinds
            .get(name)
            .copied()
            .unwrap_or(VariableKind::Continuous);
        let default_lo = match kind {
            VariableKind::Binary => 0.0,
            VariableKind::Continuous | VariableKind::Integer => f64::NEG_INFINITY,
        };
        let default_hi = match kind {
            VariableKind::Binary => 1.0,
            VariableKind::Continuous | VariableKind::Integer => f64::INFINITY,
        };
        let lo = lower_bounds
            .get(name)
            .copied()
            .map_or(default_lo, |b| b.max(default_lo));
        let hi = upper_bounds
            .get(name)
            .copied()
            .map_or(default_hi, |b| b.min(default_hi));
        variables.push(DecisionVariable {
            name: name.clone(),
            kind,
            lower: lo,
            upper: hi,
        });
    }

    let mut stages = Vec::with_capacity(spec.lexicographic_tiers.len());
    for tier_group in &spec.lexicographic_tiers {
        stages.push(lower_tier_stage(
            tier_group,
            &mut variables,
            &mut constraints,
        )?);
    }

    Ok(LexicographicProblem {
        variables,
        constraints,
        stages,
    })
}

/// Lower an [`OptimizationProblemSpec`] and solve it lexicographically.
pub fn solve_optimization_spec(
    spec: &OptimizationProblemSpec,
    extra_constraints: &[LinearConstraint],
    variable_kinds: &BTreeMap<String, VariableKind>,
    config: &SolverConfig,
) -> Result<LexicographicOutcome, SolveError> {
    let problem = lower_spec_to_lexicographic(spec, extra_constraints, variable_kinds)?;
    solve_lexicographic(&problem, config)
}

fn lower_tier_stage(
    tier_group: &LexicographicTier,
    variables: &mut Vec<DecisionVariable>,
    constraints: &mut Vec<LinearConstraint>,
) -> Result<LexicographicStage, SolveError> {
    let mut terms: BTreeMap<String, f64> = BTreeMap::new();
    let mut stage_eps: Option<f64> = None;

    for obj in &tier_group.objectives {
        let metric = normalize_metric_name(&obj.metric_expr);
        let weight = u64_to_f64(obj.weight.max(1))?;
        if let Some(eps) = obj.epsilon_tolerance {
            let eps_f = i128_to_f64(eps)?;
            if eps_f < 0.0 {
                return Err(SolveError::InvalidNumber(format!(
                    "objective `{}` epsilon_tolerance must be non-negative",
                    obj.id
                )));
            }
            stage_eps = Some(stage_eps.map_or(eps_f, |cur| cur.min(eps_f)));
        }
        lower_objective_decl(obj, &metric, weight, variables, constraints, &mut terms)?;
    }

    let epsilon_tolerance = if tier_group.tier.is_hard_non_compensatory() {
        0.0
    } else {
        stage_eps.unwrap_or(0.0)
    };
    Ok(LexicographicStage {
        tier: tier_group.tier,
        label: tier_group.tier.as_str().to_owned(),
        objective: LinearObjective {
            sense: ObjectiveSense::Minimize,
            terms,
            constant: 0.0,
        },
        epsilon_tolerance,
    })
}

fn lower_objective_decl(
    obj: &GoalObjectiveDecl,
    metric: &str,
    weight: f64,
    variables: &mut Vec<DecisionVariable>,
    constraints: &mut Vec<LinearConstraint>,
    terms: &mut BTreeMap<String, f64>,
) -> Result<(), SolveError> {
    match obj.direction {
        OptimizationDirection::Minimize => {
            *terms.entry(metric.to_owned()).or_insert(0.0) += weight;
            push_optional_bounds(
                constraints,
                &obj.id,
                metric,
                obj.bounds.lower_bound,
                obj.bounds.upper_bound,
            )?;
        }
        OptimizationDirection::Maximize => {
            *terms.entry(metric.to_owned()).or_insert(0.0) -= weight;
            push_optional_bounds(
                constraints,
                &obj.id,
                metric,
                obj.bounds.lower_bound,
                obj.bounds.upper_bound,
            )?;
        }
        OptimizationDirection::AchieveThreshold => {
            let target = i128_to_f64(obj.target_value.unwrap_or(0))?;
            let slack = format!("__shortfall_{}", obj.id);
            variables.push(DecisionVariable::continuous(
                slack.clone(),
                0.0,
                f64::INFINITY,
            ));
            constraints.push(LinearConstraint::ge(
                format!("__threshold_{}", obj.id),
                [(metric.to_owned(), 1.0), (slack.clone(), 1.0)],
                target,
            ));
            *terms.entry(slack).or_insert(0.0) += weight;
        }
        OptimizationDirection::SatisfyBand => {
            if let Some(lo) = obj.bounds.lower_bound {
                let lo_f = i128_to_f64(lo)?;
                let dev_lo = format!("__band_lo_{}", obj.id);
                variables.push(DecisionVariable::continuous(
                    dev_lo.clone(),
                    0.0,
                    f64::INFINITY,
                ));
                constraints.push(LinearConstraint::ge(
                    format!("__band_lo_c_{}", obj.id),
                    [(metric.to_owned(), 1.0), (dev_lo.clone(), 1.0)],
                    lo_f,
                ));
                *terms.entry(dev_lo).or_insert(0.0) += weight;
            }
            if let Some(hi) = obj.bounds.upper_bound {
                let hi_f = i128_to_f64(hi)?;
                let dev_hi = format!("__band_hi_{}", obj.id);
                variables.push(DecisionVariable::continuous(
                    dev_hi.clone(),
                    0.0,
                    f64::INFINITY,
                ));
                constraints.push(LinearConstraint::le(
                    format!("__band_hi_c_{}", obj.id),
                    [(metric.to_owned(), 1.0), (dev_hi.clone(), -1.0)],
                    hi_f,
                ));
                *terms.entry(dev_hi).or_insert(0.0) += weight;
            }
        }
    }
    Ok(())
}

fn push_optional_bounds(
    constraints: &mut Vec<LinearConstraint>,
    id: &str,
    metric: &str,
    lower: Option<i128>,
    upper: Option<i128>,
) -> Result<(), SolveError> {
    if let Some(lo) = lower {
        constraints.push(LinearConstraint::ge(
            format!("__obj_lo_{id}"),
            [(metric.to_owned(), 1.0)],
            i128_to_f64(lo)?,
        ));
    }
    if let Some(hi) = upper {
        constraints.push(LinearConstraint::le(
            format!("__obj_hi_{id}"),
            [(metric.to_owned(), 1.0)],
            i128_to_f64(hi)?,
        ));
    }
    Ok(())
}

fn normalize_metric_name(expr: &str) -> String {
    expr.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn i128_to_f64(value: i128) -> Result<f64, SolveError> {
    let parsed = value
        .to_string()
        .parse::<f64>()
        .map_err(|err| SolveError::InvalidNumber(err.to_string()))?;
    if !parsed.is_finite() {
        return Err(SolveError::InvalidNumber(format!(
            "integer `{value}` overflows finite f64"
        )));
    }
    Ok(parsed)
}

fn u64_to_f64(value: u64) -> Result<f64, SolveError> {
    let parsed = value
        .to_string()
        .parse::<f64>()
        .map_err(|err| SolveError::InvalidNumber(err.to_string()))?;
    if !parsed.is_finite() {
        return Err(SolveError::InvalidNumber(format!(
            "weight `{value}` overflows finite f64"
        )));
    }
    Ok(parsed)
}

pub(super) fn bound_json(value: f64) -> JsonValue {
    if value.is_infinite() {
        if value.is_sign_positive() {
            JsonValue::String("inf".to_owned())
        } else {
            JsonValue::String("-inf".to_owned())
        }
    } else {
        JsonValue::Number(normalize_float(value))
    }
}

pub(super) fn problem_to_json(
    kind: &str,
    variables: &[DecisionVariable],
    constraints: &[LinearConstraint],
    stages: &[LexicographicStage],
) -> JsonValue {
    let mut vars_sorted = variables.to_vec();
    vars_sorted.sort_by(|a, b| a.name.cmp(&b.name));
    let vars_json = JsonValue::Array(
        vars_sorted
            .into_iter()
            .map(|v| {
                let mut obj = BTreeMap::new();
                obj.insert("name".to_owned(), JsonValue::String(v.name));
                obj.insert(
                    "kind".to_owned(),
                    JsonValue::String(v.kind.as_str().to_owned()),
                );
                obj.insert("lower".to_owned(), bound_json(v.lower));
                obj.insert("upper".to_owned(), bound_json(v.upper));
                JsonValue::Object(obj)
            })
            .collect(),
    );

    let constraints_json = JsonValue::Array(
        constraints
            .iter()
            .map(|c| {
                let mut obj = BTreeMap::new();
                obj.insert("name".to_owned(), JsonValue::String(c.name.clone()));
                obj.insert(
                    "sense".to_owned(),
                    JsonValue::String(c.sense.as_str().to_owned()),
                );
                obj.insert("rhs".to_owned(), JsonValue::Number(normalize_float(c.rhs)));
                obj.insert(
                    "terms".to_owned(),
                    JsonValue::Object(
                        c.terms
                            .iter()
                            .map(|(k, &v)| (k.clone(), JsonValue::Number(normalize_float(v))))
                            .collect(),
                    ),
                );
                JsonValue::Object(obj)
            })
            .collect(),
    );

    let stages_json = JsonValue::Array(
        stages
            .iter()
            .map(|s| {
                let mut obj = BTreeMap::new();
                obj.insert(
                    "tier".to_owned(),
                    JsonValue::String(s.tier.as_str().to_owned()),
                );
                obj.insert("label".to_owned(), JsonValue::String(s.label.clone()));
                obj.insert(
                    "sense".to_owned(),
                    JsonValue::String(s.objective.sense.as_str().to_owned()),
                );
                obj.insert(
                    "constant".to_owned(),
                    JsonValue::Number(normalize_float(s.objective.constant)),
                );
                obj.insert(
                    "epsilonTolerance".to_owned(),
                    JsonValue::Number(normalize_float(s.epsilon_tolerance)),
                );
                obj.insert(
                    "terms".to_owned(),
                    JsonValue::Object(
                        s.objective
                            .terms
                            .iter()
                            .map(|(k, &v)| (k.clone(), JsonValue::Number(normalize_float(v))))
                            .collect(),
                    ),
                );
                JsonValue::Object(obj)
            })
            .collect(),
    );

    let mut root = BTreeMap::new();
    root.insert("kind".to_owned(), JsonValue::String(kind.to_owned()));
    root.insert("variables".to_owned(), vars_json);
    root.insert("constraints".to_owned(), constraints_json);
    root.insert("stages".to_owned(), stages_json);
    JsonValue::Object(root)
}

pub(super) fn hash_problem_json(value: &JsonValue) -> Result<String, SolveError> {
    domain_hash_hex(PROBLEM_HASH_DOMAIN, value)
        .map_err(|err| SolveError::Canonicalization(err.to_string()))
}
