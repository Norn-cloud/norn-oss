//! `norn optimize`: governed Ring-0 LP, MILP, lexicographic, `CVaR`, and
//! asymmetric decision-economics CLI subcommand (#19).

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use clap::Args;
use norn_checker_wasm::optimization::{
    ConstraintSense, CvarCertificate, CvarConstraint, DecisionEconomicsInput,
    DecisionEconomicsPolicy, DecisionVariable, EconomicsRefusal, LexicographicProblem,
    LexicographicStage, LinearConstraint, LinearObjective, LinearProgram, MilpProblem,
    ObjectiveSense, OptimizationReceipt, PriorityTier, SafetyFloorOverride, ScenarioDraw,
    SolveStatus, SolverConfig, VariableKind, evaluate_cvar_certificate,
    lower_cvar_into_lexicographic, lower_cvar_into_lp, lower_cvar_into_milp, solve_lexicographic,
    solve_lp, solve_milp,
};
use norn_ir::JsonValue;
use norn_ir::canonical::canonical_json_of;
use serde::Deserialize;
use serde_json::{Value, json};

use crate::authoring::CommandOutput;

const MAX_OPTIMIZE_BYTES: u64 = 16 * 1024 * 1024;

/// Arguments for `norn optimize`.
#[derive(Debug, Args)]
pub(crate) struct OptimizeArgs {
    /// Path to a canonical optimization problem JSON file (LP, MILP, lexicographic, or economics).
    #[arg(long, required_unless_present = "economics")]
    pub(crate) problem: Option<PathBuf>,
    /// Optional path to a decision-economics JSON file (Bayes threshold, Newsvendor quantile, or safety floor).
    #[arg(long)]
    pub(crate) economics: Option<PathBuf>,
    /// Emit the canonical governed JSON receipt (or structured refusal JSON).
    #[arg(long)]
    pub(crate) json: bool,
}

#[derive(Debug, Deserialize)]
#[serde(untagged)]
enum WireBound {
    Number(f64),
    Text(String),
}

impl WireBound {
    fn to_f64(&self, label: &str) -> Result<f64, String> {
        match self {
            Self::Number(v) if v.is_nan() => Err(format!("{label} must not be NaN")),
            Self::Number(v) => Ok(*v),
            Self::Text(s) => match s.trim().to_ascii_lowercase().as_str() {
                "inf" | "+inf" | "infinity" | "+infinity" => Ok(f64::INFINITY),
                "-inf" | "-infinity" => Ok(f64::NEG_INFINITY),
                other => Err(format!("invalid bound `{other}` for {label}")),
            },
        }
    }
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct WireVariable {
    name: String,
    #[serde(default)]
    kind: Option<String>,
    #[serde(default)]
    lower: Option<WireBound>,
    #[serde(default)]
    upper: Option<WireBound>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct WireConstraint {
    name: String,
    sense: String,
    rhs: f64,
    #[serde(default)]
    terms: BTreeMap<String, f64>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct WireObjective {
    sense: String,
    #[serde(default)]
    terms: BTreeMap<String, f64>,
    #[serde(default)]
    constant: Option<f64>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct WireStage {
    tier: String,
    label: String,
    #[serde(default)]
    sense: Option<String>,
    #[serde(default)]
    constant: Option<f64>,
    #[serde(default)]
    terms: Option<BTreeMap<String, f64>>,
    #[serde(default)]
    objective: Option<WireObjective>,
    #[serde(default, alias = "epsilonTolerance")]
    epsilon_tolerance: Option<f64>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct WireScenarioDraw {
    #[serde(alias = "scenarioId")]
    scenario_id: String,
    probability: f64,
    #[serde(default)]
    coefficients: BTreeMap<String, f64>,
    rhs: f64,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct WireCvarConstraint {
    name: String,
    #[serde(alias = "alphaBps")]
    alpha_bps: u16,
    #[serde(alias = "maxTailLoss")]
    max_tail_loss: f64,
    scenarios: Vec<WireScenarioDraw>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct WireSafetyFloor {
    tier: String,
    #[serde(alias = "enforcedValue")]
    enforced_value: f64,
    rationale: String,
}

#[derive(Debug, Deserialize, Default)]
#[serde(deny_unknown_fields)]
struct WireDecisionEconomics {
    #[serde(default, alias = "decisionId")]
    decision_id: String,
    #[serde(default)]
    kind: Option<String>,
    #[serde(default, alias = "falsePositiveCost")]
    false_positive_cost: Option<f64>,
    #[serde(default, alias = "falseNegativeCost")]
    false_negative_cost: Option<f64>,
    #[serde(default)]
    threshold: Option<f64>,
    #[serde(default, alias = "underageCost")]
    underage_cost: Option<f64>,
    #[serde(default, alias = "overageCost")]
    overage_cost: Option<f64>,
    #[serde(default, alias = "criticalFractile")]
    critical_fractile: Option<f64>,
    #[serde(default, alias = "safetyFloor")]
    safety_floor: Option<WireSafetyFloor>,
    #[serde(default)]
    tier: Option<String>,
    #[serde(default, alias = "enforcedValue")]
    enforced_value: Option<f64>,
    #[serde(default, alias = "overridesExpectedCostValue")]
    overrides_expected_cost_value: Option<f64>,
    #[serde(default)]
    rationale: Option<String>,
}

#[derive(Debug, Deserialize, Default)]
#[serde(deny_unknown_fields)]
struct WireSolverConfig {
    #[serde(default, alias = "maxSimplexIterations")]
    max_simplex_iterations: Option<usize>,
    #[serde(default, alias = "maxBnbNodes")]
    max_bnb_nodes: Option<usize>,
    #[serde(default, alias = "feasibilityTolerance")]
    feasibility_tolerance: Option<f64>,
    #[serde(default, alias = "integralityTolerance")]
    integrality_tolerance: Option<f64>,
    #[serde(default, alias = "optimalityTolerance")]
    optimality_tolerance: Option<f64>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct WireProblem {
    #[serde(default)]
    kind: Option<String>,
    #[serde(default)]
    variables: Vec<WireVariable>,
    #[serde(default)]
    constraints: Vec<WireConstraint>,
    #[serde(default)]
    objective: Option<WireObjective>,
    #[serde(default)]
    stages: Vec<WireStage>,
    #[serde(default, alias = "cvarConstraints")]
    cvar_constraints: Vec<WireCvarConstraint>,
    #[serde(default, alias = "decisionEconomics")]
    decision_economics: Option<WireDecisionEconomics>,
    #[serde(default)]
    config: Option<WireSolverConfig>,
    #[serde(default, alias = "decisionId")]
    decision_id: String,
    #[serde(default, alias = "falsePositiveCost")]
    false_positive_cost: Option<f64>,
    #[serde(default, alias = "falseNegativeCost")]
    false_negative_cost: Option<f64>,
    #[serde(default)]
    threshold: Option<f64>,
    #[serde(default, alias = "underageCost")]
    underage_cost: Option<f64>,
    #[serde(default, alias = "overageCost")]
    overage_cost: Option<f64>,
    #[serde(default, alias = "criticalFractile")]
    critical_fractile: Option<f64>,
    #[serde(default, alias = "safetyFloor")]
    safety_floor: Option<WireSafetyFloor>,
    #[serde(default)]
    tier: Option<String>,
    #[serde(default, alias = "enforcedValue")]
    enforced_value: Option<f64>,
    #[serde(default, alias = "overridesExpectedCostValue")]
    overrides_expected_cost_value: Option<f64>,
    #[serde(default)]
    rationale: Option<String>,
}

impl WireProblem {
    fn into_economics(self) -> WireDecisionEconomics {
        if let Some(econ) = self.decision_economics {
            return econ;
        }
        WireDecisionEconomics {
            decision_id: self.decision_id,
            kind: self.kind,
            false_positive_cost: self.false_positive_cost,
            false_negative_cost: self.false_negative_cost,
            threshold: self.threshold,
            underage_cost: self.underage_cost,
            overage_cost: self.overage_cost,
            critical_fractile: self.critical_fractile,
            safety_floor: self.safety_floor,
            tier: self.tier,
            enforced_value: self.enforced_value,
            overrides_expected_cost_value: self.overrides_expected_cost_value,
            rationale: self.rationale,
        }
    }
}

/// Execute `norn optimize` confined to the current working directory.
pub(crate) fn execute(args: &OptimizeArgs) -> CommandOutput {
    let Ok(cwd) = std::env::current_dir() else {
        return CommandOutput::usage_or_io_error("unable to determine workspace root directory");
    };
    execute_with_boundary(args, &cwd)
}

/// Execute `norn optimize` strictly confining all input paths within `boundary_root`.
pub(crate) fn execute_with_boundary(args: &OptimizeArgs, boundary_root: &Path) -> CommandOutput {
    let external_econ = match &args.economics {
        Some(path) => match load_json::<WireDecisionEconomics>(path, boundary_root, "economics") {
            Ok(parsed) => Some(parsed),
            Err(err) => return CommandOutput::usage_or_io_error(&err),
        },
        None => None,
    };

    let Some(problem_path) = &args.problem else {
        let Some(econ_wire) = external_econ else {
            return CommandOutput::usage_or_io_error(
                "specify --problem <FILE> and/or --economics <FILE>",
            );
        };
        return run_standalone_economics(&econ_wire, args.json);
    };

    let wire = match load_json::<WireProblem>(problem_path, boundary_root, "optimization problem") {
        Ok(parsed) => parsed,
        Err(err) => return CommandOutput::usage_or_io_error(&err),
    };
    solve_problem_wire(wire, external_econ, args.json)
}

fn load_json<T: serde::de::DeserializeOwned>(
    path: &Path,
    boundary_root: &Path,
    label: &str,
) -> Result<T, String> {
    let text = read_confined_file(path, boundary_root)?;
    serde_json::from_str(&text)
        .map_err(|err| format!("{}: invalid {label} JSON: {err}", path.display()))
}

fn solve_problem_wire(
    wire: WireProblem,
    external_econ: Option<WireDecisionEconomics>,
    as_json: bool,
) -> CommandOutput {
    let kind = infer_problem_kind(&wire).to_owned();
    if kind == "economics" {
        let econ = external_econ.unwrap_or_else(|| wire.into_economics());
        return run_standalone_economics(&econ, as_json);
    }

    let derived_policy = match external_econ.as_ref().or(wire.decision_economics.as_ref()) {
        Some(econ_wire) => match derive_economics(econ_wire) {
            Ok(policy) => Some(policy),
            Err(refusal) => return output_for_economics_error(&refusal, as_json),
        },
        None => None,
    };

    let config = build_solver_config(wire.config.as_ref());
    let cvars = lower_wire_cvars(&wire.cvar_constraints);

    let receipt = match kind.as_str() {
        "lp" | "milp" => {
            solve_single_objective(kind == "milp", &wire, &cvars, derived_policy, config)
        }
        "lexicographic" | "lexicographic_milp" => {
            solve_wire_lexicographic(&wire, &cvars, derived_policy, config)
        }
        other => {
            return CommandOutput::usage_or_io_error(&format!(
                "unsupported optimization problem kind `{other}`; expected lp, milp, lexicographic, lexicographic_milp, or economics"
            ));
        }
    };

    match receipt {
        Ok(receipt) => render_receipt(&receipt, as_json),
        Err(err) => render_refusal("optimize.problem.invalid", &err, as_json),
    }
}

fn read_confined_file(path: &Path, boundary_root: &Path) -> Result<String, String> {
    let canonical_root = std::fs::canonicalize(boundary_root).map_err(|err| {
        format!(
            "{}: unable to resolve workspace root: {err}",
            boundary_root.display()
        )
    })?;
    let resolved = if path.is_absolute() {
        path.to_path_buf()
    } else {
        canonical_root.join(path)
    };
    let meta =
        std::fs::symlink_metadata(&resolved).map_err(|err| format!("{}: {err}", path.display()))?;
    if meta.file_type().is_symlink() {
        return Err(format!("{}: symlinks are refused", path.display()));
    }
    let canonical_target =
        std::fs::canonicalize(&resolved).map_err(|err| format!("{}: {err}", path.display()))?;
    if !canonical_target.starts_with(&canonical_root) {
        return Err(format!(
            "{}: path escapes workspace root {}",
            path.display(),
            canonical_root.display()
        ));
    }
    crate::cell::read_regular_file_bounded(
        &canonical_target,
        MAX_OPTIMIZE_BYTES,
        "16 MiB optimize input limit",
    )
}

fn infer_problem_kind(wire: &WireProblem) -> &str {
    if let Some(kind) = &wire.kind {
        return match kind.as_str() {
            "bayes_optimal_threshold" | "newsvendor_quantile" | "lexicographic_safety_floor" => {
                "economics"
            }
            other => other,
        };
    }
    if wire.variables.is_empty()
        && (!wire.decision_id.is_empty() || wire.decision_economics.is_some())
    {
        return "economics";
    }
    if wire.stages.len() > 1 {
        return "lexicographic_milp";
    }
    let has_discrete = wire.variables.iter().any(|v| {
        matches!(
            v.kind.as_deref().map(str::to_ascii_lowercase).as_deref(),
            Some("integer" | "binary")
        )
    });
    if has_discrete { "milp" } else { "lp" }
}

fn build_solver_config(wire: Option<&WireSolverConfig>) -> SolverConfig {
    let mut cfg = SolverConfig::default();
    if let Some(w) = wire {
        cfg.max_simplex_iterations = w
            .max_simplex_iterations
            .unwrap_or(cfg.max_simplex_iterations);
        cfg.max_bnb_nodes = w.max_bnb_nodes.unwrap_or(cfg.max_bnb_nodes);
        cfg.feasibility_tolerance = w.feasibility_tolerance.unwrap_or(cfg.feasibility_tolerance);
        cfg.integrality_tolerance = w.integrality_tolerance.unwrap_or(cfg.integrality_tolerance);
        cfg.optimality_tolerance = w.optimality_tolerance.unwrap_or(cfg.optimality_tolerance);
    }
    cfg
}

fn parse_variable_kind(raw: Option<&str>) -> Result<VariableKind, String> {
    match raw.map(str::to_ascii_lowercase).as_deref() {
        None | Some("continuous") => Ok(VariableKind::Continuous),
        Some("integer") => Ok(VariableKind::Integer),
        Some("binary") => Ok(VariableKind::Binary),
        Some(other) => Err(format!("unknown variable kind `{other}`")),
    }
}

fn parse_constraint_sense(raw: &str) -> Result<ConstraintSense, String> {
    match raw.trim().to_ascii_lowercase().as_str() {
        "le" | "<=" => Ok(ConstraintSense::Le),
        "ge" | ">=" => Ok(ConstraintSense::Ge),
        "eq" | "=" | "==" => Ok(ConstraintSense::Eq),
        other => Err(format!("unknown constraint sense `{other}`")),
    }
}

fn parse_objective_sense(raw: &str) -> Result<ObjectiveSense, String> {
    match raw.trim().to_ascii_lowercase().as_str() {
        "minimize" | "min" => Ok(ObjectiveSense::Minimize),
        "maximize" | "max" => Ok(ObjectiveSense::Maximize),
        other => Err(format!("unknown objective sense `{other}`")),
    }
}

fn parse_priority_tier(raw: &str) -> Result<PriorityTier, String> {
    match raw.trim().to_ascii_lowercase().as_str() {
        "constitutional_hard" => Ok(PriorityTier::ConstitutionalHard),
        "safety_harm_floor" => Ok(PriorityTier::SafetyHarmFloor),
        "legal_normative" => Ok(PriorityTier::LegalNormative),
        "strategic_mission" => Ok(PriorityTier::StrategicMission),
        "operational_target" => Ok(PriorityTier::OperationalTarget),
        other => Err(format!("unknown priority tier `{other}`")),
    }
}

fn lower_variables(vars: &[WireVariable]) -> Result<Vec<DecisionVariable>, String> {
    vars.iter()
        .map(|v| {
            let kind = parse_variable_kind(v.kind.as_deref())?;
            let lower = match &v.lower {
                Some(b) => b.to_f64(&format!("variable `{}`.lower", v.name))?,
                None => 0.0,
            };
            let upper = match &v.upper {
                Some(b) => b.to_f64(&format!("variable `{}`.upper", v.name))?,
                None if kind == VariableKind::Binary => 1.0,
                None => f64::INFINITY,
            };
            Ok(DecisionVariable {
                name: v.name.clone(),
                kind,
                lower,
                upper,
            })
        })
        .collect()
}

fn lower_constraints(cons: &[WireConstraint]) -> Result<Vec<LinearConstraint>, String> {
    cons.iter()
        .map(|c| {
            Ok(LinearConstraint {
                name: c.name.clone(),
                terms: c.terms.clone(),
                sense: parse_constraint_sense(&c.sense)?,
                rhs: c.rhs,
            })
        })
        .collect()
}

fn lower_single_objective(
    objective: Option<&WireObjective>,
    stages: &[WireStage],
) -> Result<LinearObjective, String> {
    if let Some(obj) = objective {
        return Ok(LinearObjective {
            sense: parse_objective_sense(&obj.sense)?,
            terms: obj.terms.clone(),
            constant: obj.constant.unwrap_or(0.0),
        });
    }
    stages.first().map_or_else(
        || Err("problem must declare an `objective` or at least one entry in `stages`".to_owned()),
        lower_stage_objective,
    )
}

fn lower_stage_objective(stage: &WireStage) -> Result<LinearObjective, String> {
    if let Some(obj) = &stage.objective {
        return Ok(LinearObjective {
            sense: parse_objective_sense(&obj.sense)?,
            terms: obj.terms.clone(),
            constant: obj.constant.unwrap_or(0.0),
        });
    }
    let Some(sense_raw) = &stage.sense else {
        return Err(format!("stage `{}` is missing `sense`", stage.label));
    };
    Ok(LinearObjective {
        sense: parse_objective_sense(sense_raw)?,
        terms: stage.terms.clone().unwrap_or_default(),
        constant: stage.constant.unwrap_or(0.0),
    })
}

fn lower_wire_cvars(cvars: &[WireCvarConstraint]) -> Vec<CvarConstraint> {
    cvars
        .iter()
        .map(|c| CvarConstraint {
            name: c.name.clone(),
            alpha_bps: c.alpha_bps,
            max_tail_loss: c.max_tail_loss,
            scenarios: c
                .scenarios
                .iter()
                .map(|s| ScenarioDraw {
                    scenario_id: s.scenario_id.clone(),
                    probability: s.probability,
                    coefficients: s.coefficients.clone(),
                    rhs: s.rhs,
                })
                .collect(),
        })
        .collect()
}

fn derive_economics(
    wire: &WireDecisionEconomics,
) -> Result<DecisionEconomicsPolicy, EconomicsRefusal> {
    let _ = (
        &wire.kind,
        wire.threshold,
        wire.critical_fractile,
        wire.overrides_expected_cost_value,
    );
    let safety_floor = if let Some(floor) = &wire.safety_floor {
        let tier = parse_priority_tier(&floor.tier).map_err(|_err| {
            EconomicsRefusal::InvalidSafetyFloorTier {
                tier: PriorityTier::OperationalTarget,
            }
        })?;
        Some(SafetyFloorOverride {
            tier,
            enforced_value: floor.enforced_value,
            rationale: floor.rationale.clone(),
        })
    } else if let (Some(tier_raw), Some(val), Some(rationale)) =
        (&wire.tier, wire.enforced_value, &wire.rationale)
    {
        let tier = parse_priority_tier(tier_raw).map_err(|_err| {
            EconomicsRefusal::InvalidSafetyFloorTier {
                tier: PriorityTier::OperationalTarget,
            }
        })?;
        Some(SafetyFloorOverride {
            tier,
            enforced_value: val,
            rationale: rationale.clone(),
        })
    } else {
        None
    };

    DecisionEconomicsPolicy::derive(&DecisionEconomicsInput {
        decision_id: wire.decision_id.clone(),
        false_positive_cost: wire.false_positive_cost,
        false_negative_cost: wire.false_negative_cost,
        underage_cost: wire.underage_cost,
        overage_cost: wire.overage_cost,
        safety_floor,
    })
}

fn run_standalone_economics(wire: &WireDecisionEconomics, as_json: bool) -> CommandOutput {
    match derive_economics(wire) {
        Ok(policy) if as_json => {
            let mut map = BTreeMap::new();
            map.insert("status".to_owned(), JsonValue::String("ok".to_owned()));
            map.insert("economicsPolicy".to_owned(), policy.to_json());
            match canonical_json_of(&JsonValue::Object(map))
                .map_err(|e| e.to_string())
                .and_then(|bytes| String::from_utf8(bytes).map_err(|e| e.to_string()))
            {
                Ok(doc) => CommandOutput::ok(doc),
                Err(err) => CommandOutput::usage_or_io_error(&err),
            }
        }
        Ok(policy) => CommandOutput::ok(format!(
            "decision {}: effective_value={}",
            policy.decision_id,
            policy.effective_value()
        )),
        Err(refusal) => output_for_economics_error(&refusal, as_json),
    }
}

fn economics_refusal_code(refusal: &EconomicsRefusal) -> &'static str {
    match refusal {
        EconomicsRefusal::UndeclaredAsymmetricRisk { .. } => {
            "optimize.economics.undeclared_asymmetric_risk"
        }
        EconomicsRefusal::InvalidCost { .. } => "optimize.economics.invalid_cost",
        EconomicsRefusal::AmbiguousCostModel { .. } => "optimize.economics.ambiguous_cost_model",
        EconomicsRefusal::InvalidSafetyFloorTier { .. } => {
            "optimize.economics.invalid_safety_floor_tier"
        }
        EconomicsRefusal::InvalidSafetyFloorValue { .. } => {
            "optimize.economics.invalid_safety_floor_value"
        }
        EconomicsRefusal::EmptyIdentifier(_) => "optimize.economics.empty_identifier",
    }
}

fn output_for_economics_error(refusal: &EconomicsRefusal, as_json: bool) -> CommandOutput {
    render_refusal(
        economics_refusal_code(refusal),
        &refusal.to_string(),
        as_json,
    )
}

fn solve_single_objective(
    is_milp: bool,
    wire: &WireProblem,
    cvars: &[CvarConstraint],
    economics: Option<DecisionEconomicsPolicy>,
    config: SolverConfig,
) -> Result<OptimizationReceipt, String> {
    let variables = lower_variables(&wire.variables)?;
    let constraints = lower_constraints(&wire.constraints)?;
    let objective = lower_single_objective(wire.objective.as_ref(), &wire.stages)?;
    if is_milp {
        let mut milp = MilpProblem {
            variables,
            constraints,
            objective,
        };
        for cvar in cvars {
            lower_cvar_into_milp(&mut milp, cvar).map_err(|e| e.to_string())?;
        }
        let outcome = solve_milp(&milp, &config).map_err(|e| e.to_string())?;
        let certs = certify_cvars(cvars, &outcome.solution, outcome.status, config)?;
        return OptimizationReceipt::from_milp_outcome(&milp, &outcome, economics, certs)
            .map_err(|e| e.to_string());
    }
    let mut lp = LinearProgram {
        variables,
        constraints,
        objective,
    };
    for cvar in cvars {
        lower_cvar_into_lp(&mut lp, cvar).map_err(|e| e.to_string())?;
    }
    let outcome = solve_lp(&lp, &config).map_err(|e| e.to_string())?;
    let certs = certify_cvars(cvars, &outcome.solution, outcome.status, config)?;
    OptimizationReceipt::from_lp_outcome(&lp, &outcome, economics, certs).map_err(|e| e.to_string())
}

fn solve_wire_lexicographic(
    wire: &WireProblem,
    cvars: &[CvarConstraint],
    economics: Option<DecisionEconomicsPolicy>,
    config: SolverConfig,
) -> Result<OptimizationReceipt, String> {
    let lowered_stages = wire
        .stages
        .iter()
        .map(|s| {
            Ok(LexicographicStage {
                tier: parse_priority_tier(&s.tier)?,
                label: s.label.clone(),
                objective: lower_stage_objective(s)?,
                epsilon_tolerance: s.epsilon_tolerance.unwrap_or(0.0),
            })
        })
        .collect::<Result<Vec<_>, String>>()?;
    let mut prob = LexicographicProblem {
        variables: lower_variables(&wire.variables)?,
        constraints: lower_constraints(&wire.constraints)?,
        stages: lowered_stages,
    };
    for cvar in cvars {
        lower_cvar_into_lexicographic(&mut prob, cvar).map_err(|e| e.to_string())?;
    }
    let outcome = solve_lexicographic(&prob, &config).map_err(|e| e.to_string())?;
    let certs = certify_cvars(cvars, &outcome.solution, outcome.status, config)?;
    OptimizationReceipt::from_lexicographic_outcome(&prob, &outcome, economics, certs)
        .map_err(|e| e.to_string())
}

fn certify_cvars(
    cvars: &[CvarConstraint],
    solution: &BTreeMap<String, f64>,
    status: SolveStatus,
    config: SolverConfig,
) -> Result<Vec<CvarCertificate>, String> {
    if status != SolveStatus::Optimal {
        return Ok(Vec::new());
    }
    cvars
        .iter()
        .map(|c| {
            evaluate_cvar_certificate(c, solution, config.feasibility_tolerance)
                .map_err(|e| e.to_string())
        })
        .collect()
}

fn render_receipt(receipt: &OptimizationReceipt, as_json: bool) -> CommandOutput {
    if receipt.status == SolveStatus::Optimal {
        if as_json {
            return match receipt
                .to_canonical_json_bytes()
                .map_err(|e| e.to_string())
                .and_then(|bytes| String::from_utf8(bytes).map_err(|e| e.to_string()))
            {
                Ok(doc) => CommandOutput::ok(doc),
                Err(err) => CommandOutput::usage_or_io_error(&err),
            };
        }
        let mut lines = vec![
            format!("status: {}", receipt.status.as_str()),
            format!(
                "objective: {}",
                receipt
                    .objective_value
                    .map_or_else(|| "none".to_owned(), |v| v.to_string())
            ),
            format!("receiptSha256: {}", receipt.receipt_sha256),
        ];
        for (var, val) in &receipt.solution {
            lines.push(format!("  {var} = {val}"));
        }
        return CommandOutput::ok(lines.join("\n"));
    }

    let code = match receipt.status {
        SolveStatus::Infeasible => "optimize.solver.infeasible",
        SolveStatus::Unbounded => "optimize.solver.unbounded",
        SolveStatus::WorkBudgetExhausted => "optimize.solver.work_budget_exhausted",
        SolveStatus::Optimal => "optimize.solver.optimal",
    };
    if as_json {
        let receipt_json = receipt
            .to_canonical_json_bytes()
            .ok()
            .and_then(|bytes| String::from_utf8(bytes).ok())
            .and_then(|s| serde_json::from_str::<Value>(&s).ok())
            .unwrap_or(Value::Null);
        return CommandOutput::refused(
            json!({
                "status": "refused",
                "code": code,
                "message": format!("optimization terminated with status `{}`", receipt.status.as_str()),
                "receipt": receipt_json,
            })
            .to_string(),
        );
    }
    CommandOutput::refused(format!(
        "refused [{}]: optimization terminated with status `{}` (receiptSha256: {})",
        code,
        receipt.status.as_str(),
        receipt.receipt_sha256
    ))
}

fn render_refusal(code: &str, message: &str, as_json: bool) -> CommandOutput {
    if as_json {
        CommandOutput::refused(
            json!({ "status": "refused", "code": code, "message": message }).to_string(),
        )
    } else {
        CommandOutput::refused(format!("refused [{code}]: {message}"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn milp_rostering_economics_refusal_and_confinement() {
        let Ok(d) = tempfile::tempdir() else { return };
        let run = |p: PathBuf| {
            let a = OptimizeArgs {
                problem: Some(p),
                economics: None,
                json: true,
            };
            execute_with_boundary(&a, d.path())
        };
        let (r_p, e_p) = (d.path().join("r.json"), d.path().join("e.json"));
        let s = r#"{"kind":"milp","variables":[{"name":"a","kind":"binary"},{"name":"b","kind":"binary"}],"constraints":[{"name":"c","sense":"ge","rhs":1.0,"terms":{"a":1.0,"b":1.0}}],"stages":[{"tier":"operational_target","label":"w","sense":"minimize","constant":0.0,"epsilonTolerance":0.0,"terms":{"a":40.0,"b":65.0}}]}"#;
        let e = r#"{"kind":"economics","decisionEconomics":{"decisionId":"triage"}}"#;
        assert!(std::fs::write(&r_p, s).is_ok() && std::fs::write(&e_p, e).is_ok());
        let (o1, o2) = (run(r_p.clone()), run(r_p));
        let j: Value = serde_json::from_str(&o1.stdout).unwrap_or(Value::Null);
        assert_eq!((o1.exit_code, o1.stdout == o2.stdout), (0, true));
        assert_eq!(j.get("status").and_then(Value::as_str), Some("optimal"));
        assert_eq!(
            j.get("receiptSha256").and_then(Value::as_str).map(str::len),
            Some(64)
        );
        assert_eq!(
            (
                j.pointer("/solution/a").and_then(Value::as_f64),
                j.pointer("/solution/b").and_then(Value::as_f64)
            ),
            (Some(1.0), Some(0.0))
        );
        let rf = run(e_p);
        let rj: Value = serde_json::from_str(&rf.stdout).unwrap_or(Value::Null);
        assert_eq!(
            (rf.exit_code, rj.get("code").and_then(Value::as_str)),
            (1, Some("optimize.economics.undeclared_asymmetric_risk"))
        );
        assert_eq!(run(PathBuf::from("../out.json")).exit_code, 2);
    }

    #[test]
    fn rejects_unknown_wire_fields() {
        let Ok(d) = tempfile::tempdir() else { return };
        let run = |name: &str, body: &str| {
            let p = d.path().join(name);
            assert!(std::fs::write(&p, body).is_ok());
            execute_with_boundary(
                &OptimizeArgs {
                    problem: Some(p),
                    economics: None,
                    json: true,
                },
                d.path(),
            )
        };
        for (name, body) in [
            (
                "bad_constraint.json",
                r#"{"kind":"lp","variables":[{"name":"x"}],"constraints":[{"name":"c","sense":"le","rhs":1.0,"coefficients":{"x":1.0}}],"objective":{"sense":"max","terms":{"x":1.0}}}"#,
            ),
            ("bad_top.json", r#"{"kind":"lp","unknownTopLevel":true}"#),
        ] {
            let out = run(name, body);
            assert_eq!(out.exit_code, 2);
            assert!(
                out.stderr.contains("invalid optimization problem JSON")
                    && out.stderr.contains("unknown field"),
                "unexpected stderr: {}",
                out.stderr
            );
        }
        for (name, body) in [
            (
                "ts_nv.json",
                r#"{"kind":"lp","variables":[{"name":"x","kind":"continuous","lower":0,"upper":1}],"constraints":[],"stages":[{"tier":"operational_target","label":"o","sense":"maximize","constant":0,"epsilonTolerance":0,"terms":{"x":1}}],"decisionEconomics":{"decisionId":"stock","kind":"newsvendor_quantile","underageCost":80,"overageCost":20,"criticalFractile":0.8}}"#,
            ),
            (
                "ts_bayes.json",
                r#"{"decisionId":"fraud","kind":"bayes_optimal_threshold","falsePositiveCost":10,"falseNegativeCost":90,"threshold":0.1}"#,
            ),
            (
                "ts_floor.json",
                r#"{"decisionId":"sepsis","kind":"lexicographic_safety_floor","tier":"safety_harm_floor","enforcedValue":0.02,"overridesExpectedCostValue":0.1,"rationale":"clinical"}"#,
            ),
        ] {
            let out = run(name, body);
            assert_eq!(out.exit_code, 0, "stderr: {}", out.stderr);
        }
    }
}
