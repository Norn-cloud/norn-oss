//! Stochastic Sample Average Approximation (SAA) and exact linear
//! Rockafellar-Uryasev Conditional Value-at-Risk (CVaR) epigraph lowering (#19).
//!
//! For confidence level `alpha = alpha_bps / 10_000` (e.g. `9500` -> 95% CVaR,
//! constraining the expected loss in the worst 5% tail) and discrete scenarios
//! `(p_s, loss_s(x))` where `loss_s(x) = sum_j(coefficients[j] * x_j) - rhs`:
//!
//! ```text
//!   z_s >= 0                                        for all s
//!   sum_j(coefficients[j] * x_j) - eta - z_s <= rhs for all s
//!   eta + (1 / (1 - alpha)) * sum_s(p_s * z_s) <= max_tail_loss
//! ```
//!
//! Because `eta` is an unbounded free real variable and every `z_s >= 0`, this
//! lowering is mathematically exact with zero approximation error.
//!
//! Ring 0 — pure, deterministic, zero IO, zero third-party dependencies.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt;

use norn_ir::JsonValue;

use super::simplex::normalize_float;
use super::solver::{
    DecisionVariable, LexicographicProblem, LinearConstraint, LinearObjective, LinearProgram,
    MilpProblem, ObjectiveSense,
};

const PROB_SUM_TOL: f64 = 1e-6;
const BPS_SCALE: f64 = 10_000.0;

/// One calibrated discrete scenario draw for SAA or `CVaR` tail-risk constraints.
///
/// The scenario loss evaluated at decision vector `x` is:
/// `loss_s(x) = sum_j(coefficients[j] * x_j) - rhs`.
#[derive(Debug, Clone, PartialEq)]
pub struct ScenarioDraw {
    /// Stable scenario identifier (deterministically sorted during lowering).
    pub scenario_id: String,
    /// Strictly positive scenario probability; all scenarios must sum to `1.0`.
    pub probability: f64,
    /// Linear loss coefficients over decision variables.
    pub coefficients: BTreeMap<String, f64>,
    /// Linear offset subtracted from `coefficients^T x` (e.g. initial cash reserve).
    pub rhs: f64,
}

/// Linear Rockafellar-Uryasev `CVaR` upper-bound constraint over discrete scenarios.
#[derive(Debug, Clone, PartialEq)]
pub struct CvarConstraint {
    /// Unique constraint name (used to namespace auxiliary `eta` and `z_s` variables).
    pub name: String,
    /// Confidence level in basis points in `1..=9999` (e.g. `9500` = 95% `CVaR`).
    pub alpha_bps: u16,
    /// Upper bound on `CVaR_alpha(loss(x))`.
    pub max_tail_loss: f64,
    /// Calibrated discrete scenario draws whose probabilities sum to `1.0`.
    pub scenarios: Vec<ScenarioDraw>,
}

/// Names of the auxiliary variables introduced when lowering a [`CvarConstraint`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CvarAuxVariables {
    /// Free Value-at-Risk auxiliary variable name (`eta`).
    pub var_eta: String,
    /// Scenario id -> non-negative tail excess variable name (`z_s`).
    pub scenario_excess: BTreeMap<String, String>,
}

/// Auditable tail-risk verification certificate computed directly from a solved
/// primal vector and the original [`CvarConstraint`].
#[derive(Debug, Clone, PartialEq)]
pub struct CvarCertificate {
    /// Name of the certified [`CvarConstraint`].
    pub constraint_name: String,
    /// Confidence level in basis points (e.g. `9500`).
    pub alpha_bps: u16,
    /// Declared upper bound on tail loss.
    pub max_tail_loss: f64,
    /// Exact discrete Value-at-Risk (`VaR_alpha`) estimate at the solved decision.
    pub var_estimate: f64,
    /// Exact discrete `CVaR_alpha` tail expectation at the solved decision.
    pub realized_cvar: f64,
    /// Number of calibrated scenarios evaluated.
    pub scenario_count: usize,
    /// Maximum realized loss across all scenarios.
    pub worst_scenario_loss: f64,
    /// Whether `realized_cvar <= max_tail_loss + tolerance`.
    pub satisfied: bool,
}

impl CvarCertificate {
    /// Serialize this `CVaR` certificate into deterministic canonical [`JsonValue`].
    #[must_use]
    pub fn to_json(&self) -> JsonValue {
        let mut obj = BTreeMap::new();
        obj.insert(
            "constraintName".to_owned(),
            JsonValue::String(self.constraint_name.clone()),
        );
        obj.insert(
            "alphaBps".to_owned(),
            JsonValue::Number(f64::from(self.alpha_bps)),
        );
        obj.insert(
            "maxTailLoss".to_owned(),
            JsonValue::Number(normalize_float(self.max_tail_loss)),
        );
        obj.insert(
            "varEstimate".to_owned(),
            JsonValue::Number(normalize_float(self.var_estimate)),
        );
        obj.insert(
            "realizedCvar".to_owned(),
            JsonValue::Number(normalize_float(self.realized_cvar)),
        );
        obj.insert(
            "scenarioCount".to_owned(),
            JsonValue::String(self.scenario_count.to_string()),
        );
        obj.insert(
            "worstScenarioLoss".to_owned(),
            JsonValue::Number(normalize_float(self.worst_scenario_loss)),
        );
        obj.insert("satisfied".to_owned(), JsonValue::Bool(self.satisfied));
        JsonValue::Object(obj)
    }
}

/// Fail-closed validation error for stochastic SAA / `CVaR` lowering.
#[derive(Debug, Clone, PartialEq)]
pub enum CvarError {
    /// Constraint name was blank.
    EmptyConstraintName,
    /// `alpha_bps` was outside `1..=9999`.
    InvalidAlphaBps(u16),
    /// `max_tail_loss` or a scenario coefficient/RHS was non-finite.
    NonFiniteNumber(String),
    /// Scenario list was empty.
    EmptyScenarios,
    /// Duplicate or empty scenario id.
    InvalidScenarioId(String),
    /// Scenario probability was non-positive or non-finite.
    InvalidProbability {
        /// Offending scenario id.
        scenario_id: String,
        /// Provided probability.
        probability: f64,
    },
    /// Scenario probabilities did not sum to `1.0` within tolerance.
    ProbabilitySumMismatch {
        /// Actual sum of scenario probabilities.
        sum: f64,
    },
    /// A scenario referenced an undeclared decision variable.
    UnknownVariable(String),
    /// Auxiliary variable name collided with an existing variable in the model.
    AuxVariableCollision(String),
}

impl fmt::Display for CvarError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::EmptyConstraintName => write!(f, "CVaR constraint name must not be empty"),
            Self::InvalidAlphaBps(bps) => {
                write!(f, "CVaR alpha_bps `{bps}` must be in 1..=9999")
            }
            Self::NonFiniteNumber(msg) => write!(f, "non-finite CVaR parameter: {msg}"),
            Self::EmptyScenarios => write!(f, "CVaR constraint requires at least one scenario"),
            Self::InvalidScenarioId(id) => {
                write!(f, "duplicate or empty scenario_id `{id}`")
            }
            Self::InvalidProbability {
                scenario_id,
                probability,
            } => write!(
                f,
                "scenario `{scenario_id}` has invalid probability `{probability}`"
            ),
            Self::ProbabilitySumMismatch { sum } => {
                write!(f, "scenario probabilities sum to {sum}, expected 1.0")
            }
            Self::UnknownVariable(name) => {
                write!(f, "scenario references undeclared variable `{name}`")
            }
            Self::AuxVariableCollision(name) => {
                write!(
                    f,
                    "CVaR auxiliary variable `{name}` collides with existing variable"
                )
            }
        }
    }
}

impl std::error::Error for CvarError {}

/// Lower a [`CvarConstraint`] directly into a [`LinearProgram`] using exact
/// Rockafellar-Uryasev linear epigraph constraints.
pub fn lower_cvar_into_lp(
    lp: &mut LinearProgram,
    cvar: &CvarConstraint,
) -> Result<CvarAuxVariables, CvarError> {
    lower_cvar_parts(&mut lp.variables, &mut lp.constraints, cvar)
}

/// Lower a [`CvarConstraint`] directly into a [`MilpProblem`] using exact
/// Rockafellar-Uryasev linear epigraph constraints.
pub fn lower_cvar_into_milp(
    milp: &mut MilpProblem,
    cvar: &CvarConstraint,
) -> Result<CvarAuxVariables, CvarError> {
    lower_cvar_parts(&mut milp.variables, &mut milp.constraints, cvar)
}

/// Lower a [`CvarConstraint`] directly into a [`LexicographicProblem`]'s hard
/// base constraint set using exact Rockafellar-Uryasev epigraph constraints.
pub fn lower_cvar_into_lexicographic(
    problem: &mut LexicographicProblem,
    cvar: &CvarConstraint,
) -> Result<CvarAuxVariables, CvarError> {
    lower_cvar_parts(&mut problem.variables, &mut problem.constraints, cvar)
}

/// Build a two-stage SAA expected-value [`LinearObjective`] across calibrated
/// [`ScenarioDraw`]s: `E[sum_j(coeff[j] * x_j) - rhs]`.
pub fn expected_saa_objective(
    scenarios: &[ScenarioDraw],
    sense: ObjectiveSense,
) -> Result<LinearObjective, CvarError> {
    let ordered = validate_scenarios(scenarios)?;
    let mut terms: BTreeMap<String, f64> = BTreeMap::new();
    let mut constant = 0.0_f64;
    for scenario in ordered {
        for (var, &coeff) in &scenario.coefficients {
            *terms.entry(var.clone()).or_insert(0.0) += scenario.probability * coeff;
        }
        constant -= scenario.probability * scenario.rhs;
    }
    Ok(LinearObjective {
        sense,
        terms,
        constant: normalize_float(constant),
    })
}

/// Verify and certify exact discrete `CVaR_alpha` directly against a solved
/// primal variable assignment.
pub fn evaluate_cvar_certificate(
    cvar: &CvarConstraint,
    solution: &BTreeMap<String, f64>,
    tolerance: f64,
) -> Result<CvarCertificate, CvarError> {
    validate_cvar_header(cvar)?;
    let ordered = validate_scenarios(&cvar.scenarios)?;
    let tail_mass = 1.0 - (f64::from(cvar.alpha_bps) / BPS_SCALE);

    let mut losses: Vec<(f64, f64, &str)> = Vec::with_capacity(ordered.len());
    for scenario in &ordered {
        let mut loss = -scenario.rhs;
        for (var, &coeff) in &scenario.coefficients {
            let val = solution.get(var).copied().unwrap_or(0.0);
            loss += coeff * val;
        }
        losses.push((loss, scenario.probability, scenario.scenario_id.as_str()));
    }
    // Sort descending by realized loss, tie-breaking deterministically by scenario_id.
    losses.sort_by(|a, b| b.0.total_cmp(&a.0).then_with(|| a.2.cmp(b.2)));

    let worst_scenario_loss = losses.first().map_or(0.0, |entry| entry.0);
    let mut remaining = tail_mass;
    let mut weighted_tail_loss = 0.0_f64;
    let mut var_estimate = worst_scenario_loss;

    for &(loss, prob, _) in &losses {
        if remaining <= 1e-15 {
            break;
        }
        let take = prob.min(remaining);
        weighted_tail_loss += take * loss;
        remaining -= take;
        var_estimate = loss;
    }

    let realized_cvar = normalize_float(weighted_tail_loss / tail_mass);
    let satisfied = realized_cvar <= cvar.max_tail_loss + tolerance.max(0.0);

    Ok(CvarCertificate {
        constraint_name: cvar.name.clone(),
        alpha_bps: cvar.alpha_bps,
        max_tail_loss: cvar.max_tail_loss,
        var_estimate: normalize_float(var_estimate),
        realized_cvar,
        scenario_count: ordered.len(),
        worst_scenario_loss: normalize_float(worst_scenario_loss),
        satisfied,
    })
}

fn lower_cvar_parts(
    variables: &mut Vec<DecisionVariable>,
    constraints: &mut Vec<LinearConstraint>,
    cvar: &CvarConstraint,
) -> Result<CvarAuxVariables, CvarError> {
    validate_cvar_header(cvar)?;
    let ordered = validate_scenarios(&cvar.scenarios)?;

    let existing_vars: BTreeSet<&str> = variables.iter().map(|v| v.name.as_str()).collect();
    for scenario in &ordered {
        for var in scenario.coefficients.keys() {
            if !existing_vars.contains(var.as_str()) {
                return Err(CvarError::UnknownVariable(var.clone()));
            }
        }
    }

    let eta_name = format!("__cvar_{}_eta", cvar.name);
    if existing_vars.contains(eta_name.as_str()) {
        return Err(CvarError::AuxVariableCollision(eta_name));
    }

    let tail_mass = 1.0 - (f64::from(cvar.alpha_bps) / BPS_SCALE);
    let inv_tail_mass = 1.0 / tail_mass;

    let mut new_vars = Vec::with_capacity(ordered.len().saturating_add(1));
    new_vars.push(DecisionVariable::free(eta_name.clone()));

    let mut new_constraints = Vec::with_capacity(ordered.len().saturating_add(1));
    let mut tail_terms: BTreeMap<String, f64> = BTreeMap::new();
    tail_terms.insert(eta_name.clone(), 1.0);

    let mut scenario_excess = BTreeMap::new();
    for scenario in ordered {
        let z_name = format!("__cvar_{}_z_{}", cvar.name, scenario.scenario_id);
        if existing_vars.contains(z_name.as_str()) {
            return Err(CvarError::AuxVariableCollision(z_name));
        }
        new_vars.push(DecisionVariable::continuous(
            z_name.clone(),
            0.0,
            f64::INFINITY,
        ));

        // sum_j(coeff_j * x_j) - eta - z_s <= rhs_s
        let mut terms = scenario.coefficients.clone();
        *terms.entry(eta_name.clone()).or_insert(0.0) -= 1.0;
        *terms.entry(z_name.clone()).or_insert(0.0) -= 1.0;
        new_constraints.push(LinearConstraint {
            name: format!("__cvar_{}_excess_{}", cvar.name, scenario.scenario_id),
            terms,
            sense: super::solver::ConstraintSense::Le,
            rhs: scenario.rhs,
        });

        tail_terms.insert(z_name.clone(), scenario.probability * inv_tail_mass);
        scenario_excess.insert(scenario.scenario_id.clone(), z_name);
    }

    // eta + (1 / (1 - alpha)) * sum_s(p_s * z_s) <= max_tail_loss
    new_constraints.push(LinearConstraint {
        name: format!("__cvar_{}_tail_bound", cvar.name),
        terms: tail_terms,
        sense: super::solver::ConstraintSense::Le,
        rhs: cvar.max_tail_loss,
    });

    variables.append(&mut new_vars);
    constraints.append(&mut new_constraints);

    Ok(CvarAuxVariables {
        var_eta: eta_name,
        scenario_excess,
    })
}

fn validate_cvar_header(cvar: &CvarConstraint) -> Result<(), CvarError> {
    if cvar.name.trim().is_empty() {
        return Err(CvarError::EmptyConstraintName);
    }
    if cvar.alpha_bps == 0 || cvar.alpha_bps >= 10_000 {
        return Err(CvarError::InvalidAlphaBps(cvar.alpha_bps));
    }
    if !cvar.max_tail_loss.is_finite() {
        return Err(CvarError::NonFiniteNumber(
            "max_tail_loss must be finite".to_owned(),
        ));
    }
    Ok(())
}

fn validate_scenarios(scenarios: &[ScenarioDraw]) -> Result<Vec<&ScenarioDraw>, CvarError> {
    if scenarios.is_empty() {
        return Err(CvarError::EmptyScenarios);
    }
    let mut seen = BTreeSet::new();
    let mut prob_sum = 0.0_f64;
    let mut ordered: Vec<&ScenarioDraw> = Vec::with_capacity(scenarios.len());

    for scenario in scenarios {
        if scenario.scenario_id.trim().is_empty() || !seen.insert(scenario.scenario_id.as_str()) {
            return Err(CvarError::InvalidScenarioId(scenario.scenario_id.clone()));
        }
        if !scenario.probability.is_finite() || scenario.probability <= 0.0 {
            return Err(CvarError::InvalidProbability {
                scenario_id: scenario.scenario_id.clone(),
                probability: scenario.probability,
            });
        }
        if !scenario.rhs.is_finite() {
            return Err(CvarError::NonFiniteNumber(format!(
                "scenario `{}` rhs must be finite",
                scenario.scenario_id
            )));
        }
        for (var, &coeff) in &scenario.coefficients {
            if !coeff.is_finite() {
                return Err(CvarError::NonFiniteNumber(format!(
                    "scenario `{}` coefficient on `{var}` must be finite",
                    scenario.scenario_id
                )));
            }
        }
        prob_sum += scenario.probability;
        ordered.push(scenario);
    }
    if (prob_sum - 1.0).abs() > PROB_SUM_TOL {
        return Err(CvarError::ProbabilitySumMismatch { sum: prob_sum });
    }
    ordered.sort_by(|a, b| a.scenario_id.cmp(&b.scenario_id));
    Ok(ordered)
}
