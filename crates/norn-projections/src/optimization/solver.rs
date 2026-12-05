//! Pure-Rust deterministic LP, MILP (Branch-and-Bound), and lexicographic
//! multi-objective optimization solver engine (#19).
//!
//! Enforces non-compensatory [`PriorityTier`] dominance by solving strictly
//! higher priority stages first and locking each tier's optimal objective
//! value as a hard constraint before optimizing lower tiers.
//!
//! Ring 0 — zero IO, zero C toolchain, zero third-party dependencies,
//! `wasm32-unknown-unknown` compatible.

use std::collections::BTreeMap;
use std::fmt;

use norn_ir::JsonValue;

use super::PriorityTier;
use super::bnb::solve_branch_and_bound;
use super::bridge::{hash_problem_json, problem_to_json};
pub use super::bridge::{lower_spec_to_lexicographic, solve_optimization_spec};
use super::simplex::{IndexedConstraint, IndexedLp, normalize_float, solve_indexed_lp};

const LOCK_NUMERICAL_MARGIN: f64 = 1e-9;

/// Integrality domain of a [`DecisionVariable`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum VariableKind {
    /// Real-valued continuous decision variable.
    Continuous,
    /// Integer-valued decision variable solved via Branch-and-Bound.
    Integer,
    /// Binary `{0, 1}` decision variable solved via Branch-and-Bound.
    Binary,
}

impl VariableKind {
    /// Canonical wire string representation.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Continuous => "continuous",
            Self::Integer => "integer",
            Self::Binary => "binary",
        }
    }
}

/// One typed decision variable with finite or infinite bounds.
#[derive(Debug, Clone, PartialEq)]
pub struct DecisionVariable {
    /// Stable variable identifier.
    pub name: String,
    /// Integrality domain (`Continuous`, `Integer`, or `Binary`).
    pub kind: VariableKind,
    /// Inclusive lower bound (may be `f64::NEG_INFINITY` for free variables).
    pub lower: f64,
    /// Inclusive upper bound (may be `f64::INFINITY`).
    pub upper: f64,
}

impl DecisionVariable {
    /// Construct a continuous variable with explicit `[lower, upper]` bounds.
    #[must_use]
    pub fn continuous(name: impl Into<String>, lower: f64, upper: f64) -> Self {
        Self {
            name: name.into(),
            kind: VariableKind::Continuous,
            lower,
            upper,
        }
    }

    /// Construct an unbounded free continuous variable `(-inf, +inf)`.
    #[must_use]
    pub fn free(name: impl Into<String>) -> Self {
        Self::continuous(name, f64::NEG_INFINITY, f64::INFINITY)
    }

    /// Construct an integer variable with explicit `[lower, upper]` bounds.
    #[must_use]
    pub fn integer(name: impl Into<String>, lower: f64, upper: f64) -> Self {
        Self {
            name: name.into(),
            kind: VariableKind::Integer,
            lower,
            upper,
        }
    }

    /// Construct a binary `{0, 1}` variable.
    #[must_use]
    pub fn binary(name: impl Into<String>) -> Self {
        Self {
            name: name.into(),
            kind: VariableKind::Binary,
            lower: 0.0,
            upper: 1.0,
        }
    }
}

/// Comparison sense of a [`LinearConstraint`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum ConstraintSense {
    /// Less-than-or-equal (`<=`).
    Le,
    /// Greater-than-or-equal (`>=`).
    Ge,
    /// Exact equality (`==`).
    Eq,
}

impl ConstraintSense {
    /// Canonical wire string representation.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Le => "le",
            Self::Ge => "ge",
            Self::Eq => "eq",
        }
    }
}

/// One linear constraint `sum_j(terms[j] * x_j) <sense> rhs`.
#[derive(Debug, Clone, PartialEq)]
pub struct LinearConstraint {
    /// Stable constraint identifier.
    pub name: String,
    /// Deterministic map from variable name to linear coefficient.
    pub terms: BTreeMap<String, f64>,
    /// Inequality or equality sense.
    pub sense: ConstraintSense,
    /// Finite right-hand side constant.
    pub rhs: f64,
}

impl LinearConstraint {
    /// Construct a `<=` linear constraint.
    #[must_use]
    pub fn le<I, K>(name: impl Into<String>, terms: I, rhs: f64) -> Self
    where
        I: IntoIterator<Item = (K, f64)>,
        K: Into<String>,
    {
        Self::new(name, terms, ConstraintSense::Le, rhs)
    }

    /// Construct a `>=` linear constraint.
    #[must_use]
    pub fn ge<I, K>(name: impl Into<String>, terms: I, rhs: f64) -> Self
    where
        I: IntoIterator<Item = (K, f64)>,
        K: Into<String>,
    {
        Self::new(name, terms, ConstraintSense::Ge, rhs)
    }

    /// Construct an `==` linear constraint.
    #[must_use]
    pub fn equal<I, K>(name: impl Into<String>, terms: I, rhs: f64) -> Self
    where
        I: IntoIterator<Item = (K, f64)>,
        K: Into<String>,
    {
        Self::new(name, terms, ConstraintSense::Eq, rhs)
    }

    fn new<I, K>(name: impl Into<String>, terms: I, sense: ConstraintSense, rhs: f64) -> Self
    where
        I: IntoIterator<Item = (K, f64)>,
        K: Into<String>,
    {
        let mut map = BTreeMap::new();
        for (var, coeff) in terms {
            *map.entry(var.into()).or_insert(0.0) += coeff;
        }
        Self {
            name: name.into(),
            terms: map,
            sense,
            rhs,
        }
    }
}

/// Optimization direction of a [`LinearObjective`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum ObjectiveSense {
    /// Minimize the linear objective.
    Minimize,
    /// Maximize the linear objective.
    Maximize,
}

impl ObjectiveSense {
    /// Canonical wire string representation.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Minimize => "minimize",
            Self::Maximize => "maximize",
        }
    }
}

/// Linear objective function `sum_j(terms[j] * x_j) + constant`.
#[derive(Debug, Clone, PartialEq)]
pub struct LinearObjective {
    /// Optimization direction (`Minimize` or `Maximize`).
    pub sense: ObjectiveSense,
    /// Deterministic map from variable name to objective coefficient.
    pub terms: BTreeMap<String, f64>,
    /// Constant objective offset.
    pub constant: f64,
}

impl LinearObjective {
    /// Construct a minimization objective.
    #[must_use]
    pub fn minimize<I, K>(terms: I) -> Self
    where
        I: IntoIterator<Item = (K, f64)>,
        K: Into<String>,
    {
        Self::new(ObjectiveSense::Minimize, terms, 0.0)
    }

    /// Construct a maximization objective.
    #[must_use]
    pub fn maximize<I, K>(terms: I) -> Self
    where
        I: IntoIterator<Item = (K, f64)>,
        K: Into<String>,
    {
        Self::new(ObjectiveSense::Maximize, terms, 0.0)
    }

    /// Construct a linear objective with an explicit constant offset.
    #[must_use]
    pub fn with_constant<I, K>(sense: ObjectiveSense, terms: I, constant: f64) -> Self
    where
        I: IntoIterator<Item = (K, f64)>,
        K: Into<String>,
    {
        Self::new(sense, terms, constant)
    }

    fn new<I, K>(sense: ObjectiveSense, terms: I, constant: f64) -> Self
    where
        I: IntoIterator<Item = (K, f64)>,
        K: Into<String>,
    {
        let mut map = BTreeMap::new();
        for (var, coeff) in terms {
            *map.entry(var.into()).or_insert(0.0) += coeff;
        }
        Self {
            sense,
            terms: map,
            constant,
        }
    }
}

/// Continuous linear program (all variables must be [`VariableKind::Continuous`]).
#[derive(Debug, Clone, PartialEq)]
pub struct LinearProgram {
    /// Continuous decision variables.
    pub variables: Vec<DecisionVariable>,
    /// Linear feasibility constraints.
    pub constraints: Vec<LinearConstraint>,
    /// Linear objective to optimize.
    pub objective: LinearObjective,
}

impl LinearProgram {
    /// Serialize the linear program into deterministic canonical [`JsonValue`].
    #[must_use]
    pub fn to_json(&self) -> JsonValue {
        problem_to_json(
            "lp",
            &self.variables,
            &self.constraints,
            &[LexicographicStage {
                tier: PriorityTier::OperationalTarget,
                label: "primary".to_owned(),
                objective: self.objective.clone(),
                epsilon_tolerance: 0.0,
            }],
        )
    }

    /// Compute the deterministic SHA-256 commitment of this problem.
    pub fn problem_sha256(&self) -> Result<String, SolveError> {
        hash_problem_json(&self.to_json())
    }
}

/// Mixed-integer linear program supporting continuous, integer, and binary variables.
#[derive(Debug, Clone, PartialEq)]
pub struct MilpProblem {
    /// Decision variables (continuous, integer, or binary).
    pub variables: Vec<DecisionVariable>,
    /// Linear feasibility constraints.
    pub constraints: Vec<LinearConstraint>,
    /// Linear objective to optimize.
    pub objective: LinearObjective,
}

impl From<LinearProgram> for MilpProblem {
    fn from(lp: LinearProgram) -> Self {
        Self {
            variables: lp.variables,
            constraints: lp.constraints,
            objective: lp.objective,
        }
    }
}

impl MilpProblem {
    /// Serialize the MILP into deterministic canonical [`JsonValue`].
    #[must_use]
    pub fn to_json(&self) -> JsonValue {
        problem_to_json(
            "milp",
            &self.variables,
            &self.constraints,
            &[LexicographicStage {
                tier: PriorityTier::OperationalTarget,
                label: "primary".to_owned(),
                objective: self.objective.clone(),
                epsilon_tolerance: 0.0,
            }],
        )
    }

    /// Compute the deterministic SHA-256 commitment of this problem.
    pub fn problem_sha256(&self) -> Result<String, SolveError> {
        hash_problem_json(&self.to_json())
    }
}

/// One preemptive stage in a [`LexicographicProblem`].
#[derive(Debug, Clone, PartialEq)]
pub struct LexicographicStage {
    /// Non-compensatory priority tier controlling stage execution order.
    pub tier: PriorityTier,
    /// Human-readable label for audit receipts.
    pub label: String,
    /// Linear objective optimized at this tier.
    pub objective: LinearObjective,
    /// Non-negative tolerance permitted when locking this stage's optimal value
    /// for lower-priority tiers (`0.0` enforces strict locking).
    pub epsilon_tolerance: f64,
}

/// Multi-stage lexicographic LP/MILP enforcing strict [`PriorityTier`] dominance.
#[derive(Debug, Clone, PartialEq)]
pub struct LexicographicProblem {
    /// Decision variables shared across all stages.
    pub variables: Vec<DecisionVariable>,
    /// Base hard feasibility constraints enforced in every stage.
    pub constraints: Vec<LinearConstraint>,
    /// Ordered priority stages (sorted by [`PriorityTier`] during solving).
    pub stages: Vec<LexicographicStage>,
}

impl LexicographicProblem {
    /// Serialize the lexicographic problem into deterministic canonical [`JsonValue`].
    #[must_use]
    pub fn to_json(&self) -> JsonValue {
        problem_to_json(
            "lexicographic_milp",
            &self.variables,
            &self.constraints,
            &self.stages,
        )
    }

    /// Compute the deterministic SHA-256 commitment of this problem.
    pub fn problem_sha256(&self) -> Result<String, SolveError> {
        hash_problem_json(&self.to_json())
    }
}

/// Deterministic budgets and numerical tolerances for the embedded solver.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct SolverConfig {
    /// Maximum total simplex pivots permitted before fail-closed exhaustion.
    pub max_simplex_iterations: usize,
    /// Maximum Branch-and-Bound nodes permitted before fail-closed exhaustion.
    pub max_bnb_nodes: usize,
    /// Primal feasibility tolerance for constraints and variable bounds.
    pub feasibility_tolerance: f64,
    /// Integrality tolerance for `Integer` and `Binary` variables.
    pub integrality_tolerance: f64,
    /// Dual reduced-cost optimality tolerance.
    pub optimality_tolerance: f64,
}

impl Default for SolverConfig {
    fn default() -> Self {
        Self {
            max_simplex_iterations: 50_000,
            max_bnb_nodes: 10_000,
            feasibility_tolerance: 1e-8,
            integrality_tolerance: 1e-7,
            optimality_tolerance: 1e-8,
        }
    }
}

/// Exact termination status of a solve.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum SolveStatus {
    /// Certified globally optimal primal solution found within tolerances.
    Optimal,
    /// Feasible region is empty (`UNSAT`).
    Infeasible,
    /// Objective improves without bound over the feasible region.
    Unbounded,
    /// Simplex iteration or Branch-and-Bound node budget reached (fail-closed).
    WorkBudgetExhausted,
}

impl SolveStatus {
    /// Canonical wire string representation.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Optimal => "optimal",
            Self::Infeasible => "infeasible",
            Self::Unbounded => "unbounded",
            Self::WorkBudgetExhausted => "work_budget_exhausted",
        }
    }
}

/// Fail-closed validation or canonicalization error before/during solving.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SolveError {
    /// A variable name was empty or declared more than once.
    DuplicateOrEmptyVariable(String),
    /// A constraint or objective referenced an undeclared variable.
    UnknownVariable(String),
    /// A continuous LP call received an integer or binary variable.
    NonContinuousVariableInLp(String),
    /// A coefficient, RHS, bound, or tolerance was `NaN` or non-finite where forbidden.
    InvalidNumber(String),
    /// A lexicographic problem had no stages to solve.
    EmptyStages,
    /// Canonical JSON hashing failed.
    Canonicalization(String),
}

impl fmt::Display for SolveError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::DuplicateOrEmptyVariable(name) => {
                write!(f, "duplicate or empty decision variable `{name}`")
            }
            Self::UnknownVariable(name) => {
                write!(f, "reference to undeclared decision variable `{name}`")
            }
            Self::NonContinuousVariableInLp(name) => {
                write!(
                    f,
                    "variable `{name}` is integer/binary; use `solve_milp` instead of `solve_lp`"
                )
            }
            Self::InvalidNumber(msg) => write!(f, "invalid numeric parameter: {msg}"),
            Self::EmptyStages => write!(f, "lexicographic problem requires at least one stage"),
            Self::Canonicalization(msg) => write!(f, "canonical encoding failed: {msg}"),
        }
    }
}

impl std::error::Error for SolveError {}

/// Single-stage LP or MILP solve outcome with feasibility residual certificate.
#[derive(Debug, Clone, PartialEq)]
pub struct SolveOutcome {
    /// Certified solve status.
    pub status: SolveStatus,
    /// Certified optimal objective value when `status == SolveStatus::Optimal`.
    pub objective_value: Option<f64>,
    /// Certified variable assignments (empty on non-optimal statuses).
    pub solution: BTreeMap<String, f64>,
    /// Proven relative/absolute optimality gap (`Some(0.0)` for certified optima).
    pub optimality_gap: Option<f64>,
    /// Maximum constraint or bound residual verified directly on the original model.
    pub max_constraint_violation: f64,
    /// Total simplex pivots executed.
    pub simplex_iterations: usize,
    /// Total Branch-and-Bound nodes explored (`0` for pure continuous LPs).
    pub bnb_nodes_explored: usize,
}

/// Per-tier outcome recorded during [`solve_lexicographic`].
#[derive(Debug, Clone, PartialEq)]
pub struct LexicographicStageOutcome {
    /// Priority tier solved in this stage.
    pub tier: PriorityTier,
    /// Stage label.
    pub label: String,
    /// Termination status of this stage.
    pub status: SolveStatus,
    /// Certified optimal value of this stage's objective when optimal.
    pub objective_value: Option<f64>,
    /// Epsilon tolerance applied when locking this stage for lower tiers.
    pub locked_tolerance: f64,
    /// Simplex pivots consumed by this stage.
    pub simplex_iterations: usize,
    /// Branch-and-Bound nodes explored in this stage.
    pub bnb_nodes_explored: usize,
}

/// Outcome of a full multi-stage lexicographic optimization solve.
#[derive(Debug, Clone, PartialEq)]
pub struct LexicographicOutcome {
    /// Overall status (`Optimal` only when every tier finishes optimally).
    pub status: SolveStatus,
    /// Per-tier outcomes in strict priority execution order.
    pub stages: Vec<LexicographicStageOutcome>,
    /// Certified final variable assignments (empty if any stage fails).
    pub solution: BTreeMap<String, f64>,
    /// Maximum constraint or bound residual verified on the final solution.
    pub max_constraint_violation: f64,
    /// Sum of simplex pivots across all stages.
    pub total_simplex_iterations: usize,
    /// Sum of Branch-and-Bound nodes across all stages.
    pub total_bnb_nodes: usize,
}

/// Solve a continuous [`LinearProgram`] using deterministic Two-Phase Simplex
/// with Bland's anti-cycling rule.
pub fn solve_lp(lp: &LinearProgram, config: &SolverConfig) -> Result<SolveOutcome, SolveError> {
    for var in &lp.variables {
        if var.kind != VariableKind::Continuous {
            return Err(SolveError::NonContinuousVariableInLp(var.name.clone()));
        }
    }
    let milp = MilpProblem {
        variables: lp.variables.clone(),
        constraints: lp.constraints.clone(),
        objective: lp.objective.clone(),
    };
    solve_milp(&milp, config)
}

/// Solve a [`MilpProblem`] using deterministic Two-Phase Simplex and
/// Best-Bound Branch-and-Bound with strict iteration and node budgets.
pub fn solve_milp(milp: &MilpProblem, config: &SolverConfig) -> Result<SolveOutcome, SolveError> {
    validate_config(config)?;
    let (var_names, kinds, indexed) = compile_indexed_lp(
        &milp.variables,
        &milp.constraints,
        &milp.objective,
        config.feasibility_tolerance,
    )?;

    let has_integer = kinds.iter().any(|k| *k != VariableKind::Continuous);
    if !has_integer {
        let res = solve_indexed_lp(&indexed, config);
        return Ok(build_solve_outcome(&var_names, &res, 0));
    }

    Ok(solve_branch_and_bound(&var_names, &kinds, &indexed, config))
}

/// Solve a [`LexicographicProblem`] by optimizing strictly higher [`PriorityTier`]
/// stages first and locking each tier's optimal value as a hard constraint.
pub fn solve_lexicographic(
    problem: &LexicographicProblem,
    config: &SolverConfig,
) -> Result<LexicographicOutcome, SolveError> {
    validate_config(config)?;
    if problem.stages.is_empty() {
        return Err(SolveError::EmptyStages);
    }

    let mut ordered: Vec<(usize, &LexicographicStage)> =
        problem.stages.iter().enumerate().collect();
    ordered.sort_by(|(idx_a, stage_a), (idx_b, stage_b)| {
        stage_a
            .tier
            .cmp(&stage_b.tier)
            .then_with(|| idx_a.cmp(idx_b))
    });

    let mut working_constraints = problem.constraints.clone();
    let mut stage_outcomes = Vec::with_capacity(ordered.len());
    let mut total_iters = 0_usize;
    let mut total_nodes = 0_usize;
    let mut final_solution = BTreeMap::new();
    let mut final_violation = 0.0_f64;

    for (stage_idx, (_, stage)) in ordered.into_iter().enumerate() {
        if !stage.epsilon_tolerance.is_finite() || stage.epsilon_tolerance < 0.0 {
            return Err(SolveError::InvalidNumber(format!(
                "stage `{}` epsilon_tolerance must be finite and non-negative",
                stage.label
            )));
        }
        let stage_config = SolverConfig {
            max_simplex_iterations: config.max_simplex_iterations.saturating_sub(total_iters),
            max_bnb_nodes: config.max_bnb_nodes.saturating_sub(total_nodes),
            ..*config
        };
        let stage_milp = MilpProblem {
            variables: problem.variables.clone(),
            constraints: working_constraints.clone(),
            objective: stage.objective.clone(),
        };
        let outcome = solve_milp(&stage_milp, &stage_config)?;
        total_iters = total_iters.saturating_add(outcome.simplex_iterations);
        total_nodes = total_nodes.saturating_add(outcome.bnb_nodes_explored);

        stage_outcomes.push(LexicographicStageOutcome {
            tier: stage.tier,
            label: stage.label.clone(),
            status: outcome.status,
            objective_value: outcome.objective_value,
            locked_tolerance: stage.epsilon_tolerance,
            simplex_iterations: outcome.simplex_iterations,
            bnb_nodes_explored: outcome.bnb_nodes_explored,
        });

        if outcome.status != SolveStatus::Optimal {
            return Ok(LexicographicOutcome {
                status: outcome.status,
                stages: stage_outcomes,
                solution: BTreeMap::new(),
                max_constraint_violation: 0.0,
                total_simplex_iterations: total_iters,
                total_bnb_nodes: total_nodes,
            });
        }

        if let Some(opt_val) = outcome.objective_value {
            let lock_rhs_base = opt_val - stage.objective.constant;
            let tol = stage.epsilon_tolerance + LOCK_NUMERICAL_MARGIN;
            let (sense, rhs) = match stage.objective.sense {
                ObjectiveSense::Minimize => (ConstraintSense::Le, lock_rhs_base + tol),
                ObjectiveSense::Maximize => (ConstraintSense::Ge, lock_rhs_base - tol),
            };
            working_constraints.push(LinearConstraint {
                name: format!("__lex_lock_{stage_idx}_{}", stage.tier.as_str()),
                terms: stage.objective.terms.clone(),
                sense,
                rhs,
            });
        }
        final_solution = outcome.solution;
        final_violation = outcome.max_constraint_violation;
    }

    Ok(LexicographicOutcome {
        status: SolveStatus::Optimal,
        stages: stage_outcomes,
        solution: final_solution,
        max_constraint_violation: final_violation,
        total_simplex_iterations: total_iters,
        total_bnb_nodes: total_nodes,
    })
}

fn validate_config(config: &SolverConfig) -> Result<(), SolveError> {
    if !config.feasibility_tolerance.is_finite() || config.feasibility_tolerance <= 0.0 {
        return Err(SolveError::InvalidNumber(
            "feasibility_tolerance must be finite and positive".to_owned(),
        ));
    }
    if !config.integrality_tolerance.is_finite() || config.integrality_tolerance <= 0.0 {
        return Err(SolveError::InvalidNumber(
            "integrality_tolerance must be finite and positive".to_owned(),
        ));
    }
    if !config.optimality_tolerance.is_finite() || config.optimality_tolerance <= 0.0 {
        return Err(SolveError::InvalidNumber(
            "optimality_tolerance must be finite and positive".to_owned(),
        ));
    }
    Ok(())
}

fn compile_indexed_lp(
    variables: &[DecisionVariable],
    constraints: &[LinearConstraint],
    objective: &LinearObjective,
    feas_tol: f64,
) -> Result<(Vec<String>, Vec<VariableKind>, IndexedLp), SolveError> {
    let mut name_to_idx: BTreeMap<String, usize> = BTreeMap::new();
    let mut var_names = Vec::with_capacity(variables.len());
    let mut kinds = Vec::with_capacity(variables.len());
    let mut lower = Vec::with_capacity(variables.len());
    let mut upper = Vec::with_capacity(variables.len());

    for var in variables {
        if var.name.trim().is_empty() || name_to_idx.contains_key(&var.name) {
            return Err(SolveError::DuplicateOrEmptyVariable(var.name.clone()));
        }
        if var.lower.is_nan() || var.upper.is_nan() {
            return Err(SolveError::InvalidNumber(format!(
                "variable `{}` has NaN bound",
                var.name
            )));
        }
        let (lb, ub) = if var.kind == VariableKind::Binary {
            (var.lower.max(0.0), var.upper.min(1.0))
        } else {
            (var.lower, var.upper)
        };
        let idx = var_names.len();
        name_to_idx.insert(var.name.clone(), idx);
        var_names.push(var.name.clone());
        kinds.push(var.kind);
        lower.push(lb);
        upper.push(ub);
    }

    if !objective.constant.is_finite() {
        return Err(SolveError::InvalidNumber(
            "objective constant must be finite".to_owned(),
        ));
    }
    let mut obj_coeffs = vec![0.0; var_names.len()];
    for (name, &coeff) in &objective.terms {
        if !coeff.is_finite() {
            return Err(SolveError::InvalidNumber(format!(
                "non-finite objective coefficient on `{name}`"
            )));
        }
        let Some(&idx) = name_to_idx.get(name) else {
            return Err(SolveError::UnknownVariable(name.clone()));
        };
        if let Some(slot) = obj_coeffs.get_mut(idx) {
            *slot += coeff;
        }
    }

    let mut rows = Vec::with_capacity(constraints.len());
    for constraint in constraints {
        if !constraint.rhs.is_finite() {
            return Err(SolveError::InvalidNumber(format!(
                "non-finite RHS on constraint `{}`",
                constraint.name
            )));
        }
        let mut coeffs = Vec::with_capacity(constraint.terms.len());
        for (name, &coeff) in &constraint.terms {
            if !coeff.is_finite() {
                return Err(SolveError::InvalidNumber(format!(
                    "non-finite coefficient on `{name}` in constraint `{}`",
                    constraint.name
                )));
            }
            let Some(&idx) = name_to_idx.get(name) else {
                return Err(SolveError::UnknownVariable(name.clone()));
            };
            if coeff.abs() > feas_tol * 1e-6 {
                coeffs.push((idx, coeff));
            }
        }
        rows.push(IndexedConstraint {
            coeffs,
            sense: constraint.sense,
            rhs: constraint.rhs,
        });
    }

    Ok((
        var_names,
        kinds,
        IndexedLp {
            num_vars: lower.len(),
            lower,
            upper,
            obj_sense: objective.sense,
            obj_coeffs,
            obj_constant: objective.constant,
            rows,
        },
    ))
}

fn build_solve_outcome(
    var_names: &[String],
    res: &super::simplex::LpResult,
    bnb_nodes: usize,
) -> SolveOutcome {
    if res.status != SolveStatus::Optimal {
        return failed_outcome(res.status, res.iterations, bnb_nodes);
    }
    let mut solution = BTreeMap::new();
    for (name, &val) in var_names.iter().zip(res.primal.iter()) {
        solution.insert(name.clone(), normalize_float(val));
    }
    SolveOutcome {
        status: SolveStatus::Optimal,
        objective_value: res.objective_value,
        solution,
        optimality_gap: Some(0.0),
        max_constraint_violation: res.max_constraint_violation,
        simplex_iterations: res.iterations,
        bnb_nodes_explored: bnb_nodes,
    }
}

pub(super) fn failed_outcome(status: SolveStatus, iterations: usize, nodes: usize) -> SolveOutcome {
    SolveOutcome {
        status,
        objective_value: None,
        solution: BTreeMap::new(),
        optimality_gap: None,
        max_constraint_violation: 0.0,
        simplex_iterations: iterations,
        bnb_nodes_explored: nodes,
    }
}
