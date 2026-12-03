//! Lexicographic multi-objective optimization compiler over L1 `goals`
//! declarations and `LawIR` invariants (#48).
//!
//! Compiles an organization's or ministry's declared goals, objectives, hard
//! constraints, and local-to-global contribution edges into a deterministic,
//! solver-ready [`OptimizationProblemSpec`]:
//!
//! 1. **Non-compensatory lexicographic priority tiers** (`ConstitutionalHard`
//!    < `SafetyHarmFloor` < `LegalNormative` < `StrategicMission` <
//!    `OperationalTarget`): safety/harm floors and constitutional invariants
//!    strictly dominate lower-tier dollar or efficiency objectives and are
//!    never collapsed into weighted monetary penalties (reinforced by Law C5
//!    unit/dimension separation).
//! 2. **Static local-vs-global conflict detection**: flags hard-constraint
//!    contradictions (`UNSAT`), priority inversions (lower tier trading off
//!    against a strictly higher tier), opposing department/parent objectives on
//!    a shared metric, and unit/dimension mismatches before a solver runs.
//!
//! Ring 0 — pure, deterministic, zero IO, zero third-party dependencies.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt;

/// Preemptive lexicographic priority tier (lower rank strictly dominates
/// higher rank; never monetized across tiers).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum PriorityTier {
    /// Rank 0: immutable constitutional / physical / hard feasibility law.
    ConstitutionalHard = 0,
    /// Rank 1: patient/human safety and harm-minimization floor (strictly
    /// dominates fiscal/dollar optimization).
    SafetyHarmFloor = 1,
    /// Rank 2: statutory, regulatory, or normative compliance constraint.
    LegalNormative = 2,
    /// Rank 3: organization-wide or ministry-level strategic mission target.
    StrategicMission = 3,
    /// Rank 4: local department efficiency, throughput, or cost target.
    OperationalTarget = 4,
}

impl PriorityTier {
    /// Wire identifier matching `goals.Goal.priority_tier` and
    /// `goals.Objective.priority_tier`.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::ConstitutionalHard => "constitutional_hard",
            Self::SafetyHarmFloor => "safety_harm_floor",
            Self::LegalNormative => "legal_normative",
            Self::StrategicMission => "strategic_mission",
            Self::OperationalTarget => "operational_target",
        }
    }

    /// Whether constraints at this tier are non-compensatory by construction.
    #[must_use]
    pub const fn is_hard_non_compensatory(self) -> bool {
        matches!(self, Self::ConstitutionalHard | Self::SafetyHarmFloor)
    }
}

/// Optimization sense of one quantified `goals.Objective`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum OptimizationDirection {
    /// Maximize the metric expression.
    Maximize,
    /// Minimize the metric expression.
    Minimize,
    /// Hold the metric within `[lower_bound, upper_bound]`.
    SatisfyBand,
    /// Meet or exceed `target_value`.
    AchieveThreshold,
}

/// Typed relationship between a local/child goal and a parent/global goal.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum ContributionEffect {
    /// Local goal reinforces parent goal.
    Supports,
    /// Local goal degrades parent goal.
    Hurts,
    /// Local goal decomposes parent goal.
    Refines,
    /// Local goal directly contradicts parent goal.
    ConflictsWith,
    /// Local goal trades off against parent goal.
    TradesOffAgainst,
}

/// Declared quantified objective (projected from `goals.Objective`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GoalObjectiveDecl {
    /// Stable objective identifier.
    pub id: String,
    /// Owning goal identifier.
    pub goal_id: String,
    /// Owning department, organization, or ministry scope identifier.
    pub scope_owner: String,
    /// Normalized ZEN metric expression (e.g. `er.patient_harm_rate`, `dept.cost_usd`).
    pub metric_expr: String,
    /// Optimization direction.
    pub direction: OptimizationDirection,
    /// Lexicographic priority tier.
    pub priority_tier: PriorityTier,
    /// Optional numeric target value (exact scaled decimal text or integer).
    pub target_value: Option<i128>,
    /// Optional inclusive lower bound (same unit/scale as `target_value`).
    pub lower_bound: Option<i128>,
    /// Optional inclusive upper bound (same unit/scale as `target_value`).
    pub upper_bound: Option<i128>,
    /// Optional unit code (`UCUM`/`QUDT`/ISO-4217) bound via Law C5.
    pub unit_code: Option<String>,
    /// Non-negative weight within the same lexicographic tier (default `1`).
    pub weight: u64,
    /// Optional epsilon slack permitted when solving strictly lower tiers.
    pub epsilon_tolerance: Option<i128>,
}

/// Declared hard constraint (projected from `goals.Constraint` or `LawIR`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GoalConstraintDecl {
    /// Stable constraint identifier.
    pub id: String,
    /// Owning goal identifier.
    pub goal_id: String,
    /// Owning department, organization, or ministry scope identifier.
    pub scope_owner: String,
    /// Optional metric expression constrained by this bound.
    pub metric_expr: Option<String>,
    /// Declarative ZEN predicate expression that must hold in the feasible set `S_0`.
    pub predicate_expr: String,
    /// Priority tier of this constraint.
    pub priority_tier: PriorityTier,
    /// Whether this constraint is non-compensatory (must be `true` for hard/safety tiers).
    pub non_compensatory: bool,
    /// Optional hard lower bound on `metric_expr`.
    pub lower_bound: Option<i128>,
    /// Optional hard upper bound on `metric_expr`.
    pub upper_bound: Option<i128>,
    /// Optional unit code (`UCUM`/`QUDT`/ISO-4217).
    pub unit_code: Option<String>,
    /// Source artifact identifier for audit provenance.
    pub source_artifact_id: String,
}

/// Declared contribution edge between a local goal and a parent/global goal.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GoalContributionDecl {
    /// Stable contribution identifier.
    pub id: String,
    /// Local / source goal id.
    pub source_goal_id: String,
    /// Target / parent goal id.
    pub target_goal_id: String,
    /// Declared effect direction.
    pub effect: ContributionEffect,
}

/// Input program for [`compile_optimization_problem`].
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct GoalProgramInput {
    /// Goal id → owning priority tier (used to detect cross-tier inversions on contribution edges).
    pub goal_tiers: BTreeMap<String, PriorityTier>,
    /// Declared quantified objectives across departments and parent org/ministry.
    pub objectives: Vec<GoalObjectiveDecl>,
    /// Declared hard constraints and pinned laws.
    pub constraints: Vec<GoalConstraintDecl>,
    /// Declared local-to-global contribution edges.
    pub contributions: Vec<GoalContributionDecl>,
}

/// Category of static local-vs-global goal conflict detected during compilation.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum GoalConflictKind {
    /// Bounds or predicates are jointly unsatisfiable (`UNSAT`).
    HardConstraintContradiction,
    /// A lower-tier goal attempts to hurt or trade off against a strictly higher non-compensatory tier.
    PriorityInversion,
    /// Two objectives optimize the same metric in opposite directions (classic local sub-optimization).
    OpposingObjectives,
    /// Two objectives or constraints reference the same metric with incompatible units (Law C5).
    UnitDimensionMismatch,
}

/// Honest evidence classification for a goal conflict finding.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum ConflictEvidence {
    /// Proven directly from declared structural metadata or interval arithmetic.
    Structural,
    /// Proven unsatisfiable over integer/scaled bounds.
    Refuted,
}

/// One detected local-vs-global goal conflict with provenance.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GoalConflictFinding {
    /// Conflict classification.
    pub kind: GoalConflictKind,
    /// Evidence label.
    pub evidence: ConflictEvidence,
    /// Local or first conflicting declaration id.
    pub local_id: String,
    /// Global or second conflicting declaration id.
    pub global_id: String,
    /// Human-readable explanation of the conflict.
    pub message: String,
}

/// One preemptive lexicographic optimization tier (solved after all strictly
/// higher tiers are fixed within their `epsilon_tolerance`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LexicographicTier {
    /// Priority rank of this tier.
    pub tier: PriorityTier,
    /// Deterministically ordered objectives sharing this rank.
    pub objectives: Vec<GoalObjectiveDecl>,
}

/// Deterministic, solver-ready lexicographic multi-objective optimization IR.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OptimizationProblemSpec {
    /// Hard feasible-set constraints `S_0` (strictly enforced before any objective).
    pub hard_constraints: Vec<GoalConstraintDecl>,
    /// Ordered preemptive optimization tiers (`tier 0` strictly dominates `tier 1`, etc.).
    pub lexicographic_tiers: Vec<LexicographicTier>,
    /// Deterministically sorted decision/metric variables referenced by objectives and constraints.
    pub decision_variables: Vec<String>,
    /// Metric expression → bound unit code (Law C5).
    pub unit_bindings: BTreeMap<String, String>,
    /// Static local-vs-global conflicts detected across departments and parent org/ministry.
    pub conflicts: Vec<GoalConflictFinding>,
}

/// Fail-closed compilation error refusing malformed or unsafe goal programs.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum OptimizationCompileError {
    /// Duplicate objective or constraint identifier.
    DuplicateId(String),
    /// A `ConstitutionalHard` or `SafetyHarmFloor` constraint was marked compensable.
    CompensableSafetyConstraint(String),
    /// An objective or constraint declared `lower_bound > upper_bound`.
    InvertedBounds {
        /// Identifier of the offending declaration.
        id: String,
        /// Lower bound.
        lower: i128,
        /// Upper bound.
        upper: i128,
    },
    /// An objective or constraint had a blank metric or predicate expression.
    EmptyExpression(String),
}

impl fmt::Display for OptimizationCompileError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::DuplicateId(id) => write!(f, "duplicate goal program declaration id `{id}`"),
            Self::CompensableSafetyConstraint(id) => write!(
                f,
                "constraint `{id}` is at a constitutional/safety tier and must be non-compensatory"
            ),
            Self::InvertedBounds { id, lower, upper } => {
                write!(
                    f,
                    "declaration `{id}` has inverted bounds ({lower} > {upper})"
                )
            }
            Self::EmptyExpression(id) => {
                write!(
                    f,
                    "declaration `{id}` has an empty metric or predicate expression"
                )
            }
        }
    }
}

impl std::error::Error for OptimizationCompileError {}

/// Normalize a metric expression for structural comparison (trim + collapse ASCII whitespace).
fn normalize_metric(expr: &str) -> String {
    expr.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// Compile a [`GoalProgramInput`] into a deterministic [`OptimizationProblemSpec`].
///
/// # Errors
///
/// Returns [`OptimizationCompileError`] on duplicate ids, inverted bounds,
/// empty expressions, or any safety/constitutional constraint marked compensable.
pub fn compile_optimization_problem(
    input: &GoalProgramInput,
) -> Result<OptimizationProblemSpec, OptimizationCompileError> {
    let mut seen_ids = BTreeSet::new();
    let mut variables = BTreeSet::new();
    let mut unit_bindings: BTreeMap<String, (String, String)> = BTreeMap::new();
    let mut conflicts = Vec::new();

    let mut hard_constraints = Vec::with_capacity(input.constraints.len());
    for constraint in &input.constraints {
        if !seen_ids.insert(constraint.id.as_str()) {
            return Err(OptimizationCompileError::DuplicateId(constraint.id.clone()));
        }
        if constraint.predicate_expr.trim().is_empty() {
            return Err(OptimizationCompileError::EmptyExpression(
                constraint.id.clone(),
            ));
        }
        if constraint.priority_tier.is_hard_non_compensatory() && !constraint.non_compensatory {
            return Err(OptimizationCompileError::CompensableSafetyConstraint(
                constraint.id.clone(),
            ));
        }
        if let (Some(lower), Some(upper)) = (constraint.lower_bound, constraint.upper_bound)
            && lower > upper
        {
            return Err(OptimizationCompileError::InvertedBounds {
                id: constraint.id.clone(),
                lower,
                upper,
            });
        }
        if let Some(metric) = &constraint.metric_expr {
            let norm = normalize_metric(metric);
            if !norm.is_empty() {
                variables.insert(norm.clone());
                record_unit(
                    &mut unit_bindings,
                    &mut conflicts,
                    &norm,
                    constraint.unit_code.as_deref(),
                    &constraint.id,
                );
            }
        }
        hard_constraints.push(constraint.clone());
    }
    hard_constraints.sort_by(|a, b| a.priority_tier.cmp(&b.priority_tier).then(a.id.cmp(&b.id)));

    let mut by_tier: BTreeMap<PriorityTier, Vec<GoalObjectiveDecl>> = BTreeMap::new();
    let mut by_metric: BTreeMap<String, Vec<&GoalObjectiveDecl>> = BTreeMap::new();
    for obj in &input.objectives {
        if !seen_ids.insert(obj.id.as_str()) {
            return Err(OptimizationCompileError::DuplicateId(obj.id.clone()));
        }
        let norm = normalize_metric(&obj.metric_expr);
        if norm.is_empty() {
            return Err(OptimizationCompileError::EmptyExpression(obj.id.clone()));
        }
        if let (Some(lower), Some(upper)) = (obj.lower_bound, obj.upper_bound)
            && lower > upper
        {
            return Err(OptimizationCompileError::InvertedBounds {
                id: obj.id.clone(),
                lower,
                upper,
            });
        }
        variables.insert(norm.clone());
        record_unit(
            &mut unit_bindings,
            &mut conflicts,
            &norm,
            obj.unit_code.as_deref(),
            &obj.id,
        );
        by_metric.entry(norm).or_default().push(obj);
        by_tier
            .entry(obj.priority_tier)
            .or_default()
            .push(obj.clone());
    }

    detect_metric_conflicts(&by_metric, &hard_constraints, &mut conflicts);
    detect_contribution_conflicts(input, &mut conflicts);

    let lexicographic_tiers = by_tier
        .into_iter()
        .map(|(tier, mut objectives)| {
            objectives.sort_by(|a, b| a.id.cmp(&b.id));
            LexicographicTier { tier, objectives }
        })
        .collect();

    Ok(OptimizationProblemSpec {
        hard_constraints,
        lexicographic_tiers,
        decision_variables: variables.into_iter().collect(),
        unit_bindings: unit_bindings
            .into_iter()
            .map(|(metric, (unit, _))| (metric, unit))
            .collect(),
        conflicts,
    })
}

fn record_unit(
    bindings: &mut BTreeMap<String, (String, String)>,
    conflicts: &mut Vec<GoalConflictFinding>,
    metric: &str,
    unit: Option<&str>,
    decl_id: &str,
) {
    let Some(unit) = unit.map(str::trim).filter(|u| !u.is_empty()) else {
        return;
    };
    if let Some((existing_unit, first_id)) = bindings.get(metric) {
        if existing_unit != unit {
            conflicts.push(GoalConflictFinding {
                kind: GoalConflictKind::UnitDimensionMismatch,
                evidence: ConflictEvidence::Structural,
                local_id: decl_id.to_owned(),
                global_id: first_id.clone(),
                message: format!(
                    "metric `{metric}` mixes unit `{unit}` ({decl_id}) with `{existing_unit}` ({first_id}); violates Law C5"
                ),
            });
        }
    } else {
        bindings.insert(metric.to_owned(), (unit.to_owned(), decl_id.to_owned()));
    }
}

fn detect_metric_conflicts(
    by_metric: &BTreeMap<String, Vec<&GoalObjectiveDecl>>,
    constraints: &[GoalConstraintDecl],
    conflicts: &mut Vec<GoalConflictFinding>,
) {
    detect_constraint_pair_conflicts(constraints, conflicts);
    for (metric, objs) in by_metric {
        detect_objective_conflicts(metric, objs, constraints, conflicts);
    }
}

fn detect_constraint_pair_conflicts(
    constraints: &[GoalConstraintDecl],
    conflicts: &mut Vec<GoalConflictFinding>,
) {
    for (i, first) in constraints.iter().enumerate() {
        let Some(metric) = first.metric_expr.as_deref().map(normalize_metric) else {
            continue;
        };
        for second in constraints.iter().skip(i.saturating_add(1)) {
            if second
                .metric_expr
                .as_deref()
                .map(normalize_metric)
                .as_deref()
                != Some(metric.as_str())
            {
                continue;
            }
            if bounds_disjoint(
                first.lower_bound,
                first.upper_bound,
                second.lower_bound,
                second.upper_bound,
            ) {
                conflicts.push(GoalConflictFinding {
                    kind: GoalConflictKind::HardConstraintContradiction,
                    evidence: ConflictEvidence::Refuted,
                    local_id: second.id.clone(),
                    global_id: first.id.clone(),
                    message: format!(
                        "constraints `{}` and `{}` impose disjoint bounds on `{metric}` (UNSAT)",
                        first.id, second.id
                    ),
                });
            }
        }
    }
}

fn detect_objective_conflicts(
    metric: &str,
    objs: &[&GoalObjectiveDecl],
    constraints: &[GoalConstraintDecl],
    conflicts: &mut Vec<GoalConflictFinding>,
) {
    for (i, first) in objs.iter().enumerate() {
        for second in objs.iter().skip(i.saturating_add(1)) {
            let opposing = matches!(
                (first.direction, second.direction),
                (
                    OptimizationDirection::Maximize,
                    OptimizationDirection::Minimize
                ) | (
                    OptimizationDirection::Minimize,
                    OptimizationDirection::Maximize
                )
            );
            if opposing {
                let (local, global) = if first.priority_tier >= second.priority_tier {
                    (first, second)
                } else {
                    (second, first)
                };
                conflicts.push(GoalConflictFinding {
                    kind: GoalConflictKind::OpposingObjectives,
                    evidence: ConflictEvidence::Structural,
                    local_id: local.id.clone(),
                    global_id: global.id.clone(),
                    message: format!(
                        "local objective `{}` ({}) opposes `{}` ({}) on metric `{metric}`",
                        local.id, local.scope_owner, global.id, global.scope_owner
                    ),
                });
            }
            if bounds_disjoint(
                first.lower_bound,
                first.upper_bound,
                second.lower_bound,
                second.upper_bound,
            ) {
                conflicts.push(GoalConflictFinding {
                    kind: GoalConflictKind::HardConstraintContradiction,
                    evidence: ConflictEvidence::Refuted,
                    local_id: first.id.clone(),
                    global_id: second.id.clone(),
                    message: format!(
                        "objectives `{}` and `{}` impose disjoint bounds on `{metric}` (UNSAT)",
                        first.id, second.id
                    ),
                });
            }
        }
        for constraint in constraints {
            let Some(c_metric) = constraint.metric_expr.as_deref().map(normalize_metric) else {
                continue;
            };
            if c_metric != metric {
                continue;
            }
            let target_conflicts = first.target_value.is_some_and(|target| {
                constraint.lower_bound.is_some_and(|lo| target < lo)
                    || constraint.upper_bound.is_some_and(|hi| target > hi)
            });
            let interval_conflicts = bounds_disjoint(
                first.lower_bound,
                first.upper_bound,
                constraint.lower_bound,
                constraint.upper_bound,
            );
            if target_conflicts || interval_conflicts {
                conflicts.push(GoalConflictFinding {
                    kind: GoalConflictKind::HardConstraintContradiction,
                    evidence: ConflictEvidence::Refuted,
                    local_id: first.id.clone(),
                    global_id: constraint.id.clone(),
                    message: format!(
                        "objective `{}` ({}) contradicts hard constraint `{}` on `{metric}` (UNSAT)",
                        first.id, first.scope_owner, constraint.id
                    ),
                });
            }
        }
    }
}

fn bounds_disjoint(
    a_lo: Option<i128>,
    a_hi: Option<i128>,
    b_lo: Option<i128>,
    b_hi: Option<i128>,
) -> bool {
    a_hi.zip(b_lo).is_some_and(|(hi, lo)| hi < lo) || b_hi.zip(a_lo).is_some_and(|(hi, lo)| hi < lo)
}

fn detect_contribution_conflicts(
    input: &GoalProgramInput,
    conflicts: &mut Vec<GoalConflictFinding>,
) {
    for edge in &input.contributions {
        let src_tier = input.goal_tiers.get(&edge.source_goal_id).copied();
        let dst_tier = input.goal_tiers.get(&edge.target_goal_id).copied();
        match edge.effect {
            ContributionEffect::ConflictsWith => {
                conflicts.push(GoalConflictFinding {
                    kind: GoalConflictKind::HardConstraintContradiction,
                    evidence: ConflictEvidence::Structural,
                    local_id: edge.source_goal_id.clone(),
                    global_id: edge.target_goal_id.clone(),
                    message: format!(
                        "goal `{}` explicitly conflicts with `{}` (edge `{}`)",
                        edge.source_goal_id, edge.target_goal_id, edge.id
                    ),
                });
            }
            ContributionEffect::Hurts | ContributionEffect::TradesOffAgainst => {
                if let (Some(src), Some(dst)) = (src_tier, dst_tier)
                    && dst.is_hard_non_compensatory()
                    && src > dst
                {
                    conflicts.push(GoalConflictFinding {
                        kind: GoalConflictKind::PriorityInversion,
                        evidence: ConflictEvidence::Structural,
                        local_id: edge.source_goal_id.clone(),
                        global_id: edge.target_goal_id.clone(),
                        message: format!(
                            "lower-tier goal `{}` ({}) cannot hurt or trade off against non-compensatory `{}` ({})",
                            edge.source_goal_id,
                            src.as_str(),
                            edge.target_goal_id,
                            dst.as_str()
                        ),
                    });
                }
            }
            ContributionEffect::Supports | ContributionEffect::Refines => {}
        }
    }
}
