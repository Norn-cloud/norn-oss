//! Lowering, bounded configuration, economics derivation, solver execution,
//! and canonical receipt projection for `POST /v1/optimize`.

use std::collections::BTreeMap;

use http::StatusCode;
use norn_cell::optimization::{
    ConstraintSense, CvarCertificate, CvarConstraint, DecisionEconomicsInput,
    DecisionEconomicsPolicy, DecisionVariable, EconomicsPolicyKind, EconomicsRefusal,
    LexicographicProblem, LexicographicStage, LexicographicStageReceipt, LinearConstraint,
    LinearObjective, LinearProgram, MilpProblem, ObjectiveSense, OptimizationReceipt, PriorityTier,
    SafetyFloorOverride, ScenarioDraw, SolveStatus, SolverConfig, VariableKind,
    evaluate_cvar_certificate, lower_cvar_into_lexicographic, lower_cvar_into_lp,
    lower_cvar_into_milp, solve_lexicographic, solve_lp, solve_milp,
};
use norn_ir::JsonValue;
use norn_ir::canonical::canonical_json_of;

use super::{
    MAX_HTTP_BNB_NODES, MAX_HTTP_CONSTRAINTS, MAX_HTTP_CVAR_CONSTRAINTS,
    MAX_HTTP_SIMPLEX_ITERATIONS, MAX_HTTP_STAGES, MAX_HTTP_TOTAL_SCENARIOS, MAX_HTTP_VARIABLES,
    NornCvarCertificate, NornDecisionEconomicsPolicy, NornOptimizationResponse,
    NornOptimizationStageReceipt, OptimizeConstraint, OptimizeCvarConstraint,
    OptimizeDecisionEconomics, OptimizeObjective, OptimizeRequest, OptimizeSolverConfig,
    OptimizeStage, OptimizeVariable,
};
use crate::refusal::{Refusal, RefusalCategory};

pub(super) fn solve_request(
    request: &OptimizeRequest,
) -> Result<NornOptimizationResponse, Refusal> {
    enforce_http_limits(request)?;
    let kind = infer_problem_kind(request);
    if kind == "economics" {
        let econ = extract_standalone_economics(request);
        let policy = derive_economics(&econ)?;
        return standalone_economics_response(&policy);
    }

    let derived_policy = match request.decision_economics.as_ref() {
        Some(econ) => Some(derive_economics(econ)?),
        None => None,
    };

    let config = build_bounded_solver_config(request.config.as_ref())?;
    let cvars = lower_cvars(&request.cvar_constraints);
    let receipt = match kind {
        "lp" | "milp" => {
            solve_single_objective(kind == "milp", request, &cvars, derived_policy, config)
        }
        "lexicographic" | "lexicographic_milp" => {
            solve_lexicographic_request(request, &cvars, derived_policy, config)
        }
        other => Err(format!(
            "unsupported optimization problem kind `{other}`; expected lp, milp, lexicographic, lexicographic_milp, or economics"
        )),
    }
    .map_err(|detail| {
        Refusal::new(
            StatusCode::BAD_REQUEST,
            "optimize.problem.invalid",
            "the optimization problem is invalid",
            detail,
        )
        .with_category(RefusalCategory::Invalid)
    })?;

    receipt_to_response(&receipt, None)
}

fn enforce_http_limits(request: &OptimizeRequest) -> Result<(), Refusal> {
    if request.variables.len() > MAX_HTTP_VARIABLES {
        return Err(limit_refusal(format!(
            "problem declares {} variables, exceeding the HTTP limit of {MAX_HTTP_VARIABLES}",
            request.variables.len()
        )));
    }
    if request.constraints.len() > MAX_HTTP_CONSTRAINTS {
        return Err(limit_refusal(format!(
            "problem declares {} constraints, exceeding the HTTP limit of {MAX_HTTP_CONSTRAINTS}",
            request.constraints.len()
        )));
    }
    if request.stages.len() > MAX_HTTP_STAGES {
        return Err(limit_refusal(format!(
            "problem declares {} stages, exceeding the HTTP limit of {MAX_HTTP_STAGES}",
            request.stages.len()
        )));
    }
    if request.cvar_constraints.len() > MAX_HTTP_CVAR_CONSTRAINTS {
        return Err(limit_refusal(format!(
            "problem declares {} CVaR constraints, exceeding the HTTP limit of {MAX_HTTP_CVAR_CONSTRAINTS}",
            request.cvar_constraints.len()
        )));
    }
    let mut total_scenarios: usize = 0;
    for cvar in &request.cvar_constraints {
        total_scenarios = total_scenarios
            .checked_add(cvar.scenarios.len())
            .ok_or_else(|| limit_refusal("CVaR scenario count overflowed HTTP bounds"))?;
        if total_scenarios > MAX_HTTP_TOTAL_SCENARIOS {
            return Err(limit_refusal(format!(
                "problem declares {total_scenarios} CVaR scenarios, exceeding the HTTP limit of {MAX_HTTP_TOTAL_SCENARIOS}"
            )));
        }
    }
    Ok(())
}

pub(super) fn limit_refusal(explanation: impl Into<String>) -> Refusal {
    Refusal::new(
        StatusCode::PAYLOAD_TOO_LARGE,
        "optimize.limits.exceeded",
        "the optimization problem exceeds HTTP bounds",
        explanation,
    )
    .with_category(RefusalCategory::Limit)
}

fn build_bounded_solver_config(
    wire: Option<&OptimizeSolverConfig>,
) -> Result<SolverConfig, Refusal> {
    let mut cfg = SolverConfig::default();
    cfg.max_simplex_iterations = cfg.max_simplex_iterations.min(MAX_HTTP_SIMPLEX_ITERATIONS);
    cfg.max_bnb_nodes = cfg.max_bnb_nodes.min(MAX_HTTP_BNB_NODES);
    let Some(w) = wire else {
        return Ok(cfg);
    };
    if let Some(iters) = w.max_simplex_iterations {
        if iters == 0 {
            return Err(invalid_problem("maxSimplexIterations must be positive"));
        }
        cfg.max_simplex_iterations = iters.min(MAX_HTTP_SIMPLEX_ITERATIONS);
    }
    if let Some(nodes) = w.max_bnb_nodes {
        if nodes == 0 {
            return Err(invalid_problem("maxBnbNodes must be positive"));
        }
        cfg.max_bnb_nodes = nodes.min(MAX_HTTP_BNB_NODES);
    }
    if let Some(tol) = w.feasibility_tolerance {
        cfg.feasibility_tolerance = validate_tolerance("feasibilityTolerance", tol)?;
    }
    if let Some(tol) = w.integrality_tolerance {
        if tol > cfg.integrality_tolerance {
            return Err(invalid_problem(format!(
                "integralityTolerance must be at most {}",
                cfg.integrality_tolerance
            )));
        }
        cfg.integrality_tolerance = validate_tolerance("integralityTolerance", tol)?;
    }
    if let Some(tol) = w.optimality_tolerance {
        cfg.optimality_tolerance = validate_tolerance("optimalityTolerance", tol)?;
    }
    Ok(cfg)
}

fn validate_tolerance(name: &str, value: f64) -> Result<f64, Refusal> {
    if !value.is_finite() || value <= 0.0 || value >= 1.0 {
        return Err(invalid_problem(format!(
            "{name} must be finite and strictly within (0, 1)"
        )));
    }
    Ok(value)
}

pub(super) fn invalid_problem(explanation: impl Into<String>) -> Refusal {
    Refusal::new(
        StatusCode::BAD_REQUEST,
        "optimize.problem.invalid",
        "the optimization problem is invalid",
        explanation,
    )
    .with_category(RefusalCategory::Invalid)
}

fn infer_problem_kind(request: &OptimizeRequest) -> &str {
    if let Some(kind) = &request.kind {
        return match kind.as_str() {
            "bayes_optimal_threshold" | "newsvendor_quantile" | "lexicographic_safety_floor" => {
                "economics"
            }
            other => other,
        };
    }
    if request.variables.is_empty()
        && (!request.decision_id.is_empty() || request.decision_economics.is_some())
    {
        return "economics";
    }
    if request.stages.len() > 1 {
        return "lexicographic_milp";
    }
    let has_discrete = request.variables.iter().any(|var| {
        matches!(
            var.kind.as_deref().map(str::to_ascii_lowercase).as_deref(),
            Some("integer" | "binary")
        )
    });
    if has_discrete { "milp" } else { "lp" }
}

fn extract_standalone_economics(request: &OptimizeRequest) -> OptimizeDecisionEconomics {
    if let Some(econ) = &request.decision_economics {
        return econ.clone();
    }
    OptimizeDecisionEconomics {
        decision_id: request.decision_id.clone(),
        kind: request.kind.clone(),
        false_positive_cost: request.false_positive_cost,
        false_negative_cost: request.false_negative_cost,
        threshold: request.threshold,
        underage_cost: request.underage_cost,
        overage_cost: request.overage_cost,
        critical_fractile: request.critical_fractile,
        safety_floor: request.safety_floor.clone(),
        tier: request.tier.clone(),
        enforced_value: request.enforced_value,
        overrides_expected_cost_value: request.overrides_expected_cost_value,
        rationale: request.rationale.clone(),
    }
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

fn lower_variables(vars: &[OptimizeVariable]) -> Result<Vec<DecisionVariable>, String> {
    vars.iter()
        .map(|var| {
            let kind = parse_variable_kind(var.kind.as_deref())?;
            let lower = match &var.lower {
                Some(bound) => bound.to_f64(&format!("variable `{}`.lower", var.name))?,
                None => 0.0,
            };
            let upper = match &var.upper {
                Some(bound) => bound.to_f64(&format!("variable `{}`.upper", var.name))?,
                None if kind == VariableKind::Binary => 1.0,
                None => f64::INFINITY,
            };
            Ok(DecisionVariable {
                name: var.name.clone(),
                kind,
                lower,
                upper,
            })
        })
        .collect()
}

fn lower_constraints(cons: &[OptimizeConstraint]) -> Result<Vec<LinearConstraint>, String> {
    cons.iter()
        .map(|constraint| {
            Ok(LinearConstraint {
                name: constraint.name.clone(),
                terms: constraint.terms.clone(),
                sense: parse_constraint_sense(&constraint.sense)?,
                rhs: constraint.rhs,
            })
        })
        .collect()
}

fn lower_single_objective(
    objective: Option<&OptimizeObjective>,
    stages: &[OptimizeStage],
) -> Result<LinearObjective, String> {
    if let Some(obj) = objective {
        return Ok(LinearObjective {
            sense: parse_objective_sense(&obj.sense)?,
            terms: obj.terms.clone(),
            constant: obj.constant.unwrap_or(0.0),
        });
    }
    match stages {
        [] => Err("problem must declare an `objective` or one entry in `stages`".to_owned()),
        [stage] => lower_stage_objective(stage),
        [_, _, ..] => Err("a single-objective solve accepts at most one stage".to_owned()),
    }
}

fn lower_stage_objective(stage: &OptimizeStage) -> Result<LinearObjective, String> {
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

fn lower_cvars(cvars: &[OptimizeCvarConstraint]) -> Vec<CvarConstraint> {
    cvars
        .iter()
        .map(|cvar| CvarConstraint {
            name: cvar.name.clone(),
            alpha_bps: cvar.alpha_bps,
            max_tail_loss: cvar.max_tail_loss,
            scenarios: cvar
                .scenarios
                .iter()
                .map(|scenario| ScenarioDraw {
                    scenario_id: scenario.scenario_id.clone(),
                    probability: scenario.probability,
                    coefficients: scenario.coefficients.clone(),
                    rhs: scenario.rhs,
                })
                .collect(),
        })
        .collect()
}

fn derive_economics(wire: &OptimizeDecisionEconomics) -> Result<DecisionEconomicsPolicy, Refusal> {
    let flat_fields = [
        wire.tier.is_some(),
        wire.enforced_value.is_some(),
        wire.rationale.is_some(),
    ];
    if flat_fields.contains(&true) && flat_fields.contains(&false) {
        return Err(invalid_problem(
            "tier, enforcedValue, and rationale must be supplied together",
        ));
    }
    let safety_floor = if let Some(floor) = &wire.safety_floor {
        let tier = parse_priority_tier(&floor.tier).map_err(invalid_problem)?;
        Some(SafetyFloorOverride {
            tier,
            enforced_value: floor.enforced_value,
            rationale: floor.rationale.clone(),
        })
    } else if let (Some(tier_raw), Some(val), Some(rationale)) =
        (&wire.tier, wire.enforced_value, &wire.rationale)
    {
        let tier = parse_priority_tier(tier_raw).map_err(invalid_problem)?;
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
        binary_costs: norn_cell::optimization::BinaryDecisionCosts {
            false_positive_cost: wire.false_positive_cost,
            false_negative_cost: wire.false_negative_cost,
        },
        inventory_costs: norn_cell::optimization::InventoryDecisionCosts {
            underage_cost: wire.underage_cost,
            overage_cost: wire.overage_cost,
        },
        safety_floor,
    })
    .map_err(|refusal| economics_refusal(&refusal))
}

fn economics_refusal(refusal: &EconomicsRefusal) -> Refusal {
    let (code, category) = match refusal {
        EconomicsRefusal::UndeclaredAsymmetricRisk { .. } => (
            "optimize.economics.undeclared_asymmetric_risk",
            RefusalCategory::Precondition,
        ),
        EconomicsRefusal::InvalidCost { .. } => {
            ("optimize.economics.invalid_cost", RefusalCategory::Invalid)
        }
        EconomicsRefusal::AmbiguousCostModel { .. } => (
            "optimize.economics.ambiguous_cost_model",
            RefusalCategory::Invalid,
        ),
        EconomicsRefusal::InvalidSafetyFloorTier { .. } => (
            "optimize.economics.invalid_safety_floor_tier",
            RefusalCategory::Invalid,
        ),
        EconomicsRefusal::InvalidSafetyFloorValue { .. } => (
            "optimize.economics.invalid_safety_floor_value",
            RefusalCategory::Invalid,
        ),
        EconomicsRefusal::EmptyIdentifier(_) => (
            "optimize.economics.empty_identifier",
            RefusalCategory::Invalid,
        ),
    };
    Refusal::new(
        StatusCode::UNPROCESSABLE_ENTITY,
        code,
        "decision economics specification refused",
        refusal.to_string(),
    )
    .with_category(category)
}

fn solve_single_objective(
    is_milp: bool,
    request: &OptimizeRequest,
    cvars: &[CvarConstraint],
    economics: Option<DecisionEconomicsPolicy>,
    config: SolverConfig,
) -> Result<OptimizationReceipt, String> {
    let variables = lower_variables(&request.variables)?;
    let constraints = lower_constraints(&request.constraints)?;
    let objective = lower_single_objective(request.objective.as_ref(), &request.stages)?;
    if is_milp {
        let mut milp = MilpProblem {
            variables,
            constraints,
            objective,
        };
        for cvar in cvars {
            lower_cvar_into_milp(&mut milp, cvar).map_err(|err| err.to_string())?;
        }
        let outcome = solve_milp(&milp, &config).map_err(|err| err.to_string())?;
        let certs = certify_cvars(cvars, &outcome.solution, outcome.status, config)?;
        return OptimizationReceipt::from_milp_outcome(&milp, &outcome, economics, certs)
            .map_err(|err| err.to_string());
    }
    let mut lp = LinearProgram {
        variables,
        constraints,
        objective,
    };
    for cvar in cvars {
        lower_cvar_into_lp(&mut lp, cvar).map_err(|err| err.to_string())?;
    }
    let outcome = solve_lp(&lp, &config).map_err(|err| err.to_string())?;
    let certs = certify_cvars(cvars, &outcome.solution, outcome.status, config)?;
    OptimizationReceipt::from_lp_outcome(&lp, &outcome, economics, certs)
        .map_err(|err| err.to_string())
}

fn solve_lexicographic_request(
    request: &OptimizeRequest,
    cvars: &[CvarConstraint],
    economics: Option<DecisionEconomicsPolicy>,
    config: SolverConfig,
) -> Result<OptimizationReceipt, String> {
    let lowered_stages = request
        .stages
        .iter()
        .map(|stage| {
            let tier = parse_priority_tier(&stage.tier)?;
            let epsilon_tolerance = stage.epsilon_tolerance.unwrap_or(0.0);
            if tier.is_hard_non_compensatory() && epsilon_tolerance != 0.0 {
                return Err(format!(
                    "epsilonTolerance must be zero on the {} tier",
                    tier.as_str()
                ));
            }
            Ok(LexicographicStage {
                tier,
                label: stage.label.clone(),
                objective: lower_stage_objective(stage)?,
                epsilon_tolerance,
            })
        })
        .collect::<Result<Vec<_>, String>>()?;
    let mut prob = LexicographicProblem {
        variables: lower_variables(&request.variables)?,
        constraints: lower_constraints(&request.constraints)?,
        stages: lowered_stages,
    };
    for cvar in cvars {
        lower_cvar_into_lexicographic(&mut prob, cvar).map_err(|err| err.to_string())?;
    }
    let outcome = solve_lexicographic(&prob, &config).map_err(|err| err.to_string())?;
    let certs = certify_cvars(cvars, &outcome.solution, outcome.status, config)?;
    OptimizationReceipt::from_lexicographic_outcome(&prob, &outcome, economics, certs)
        .map_err(|err| err.to_string())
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
        .map(|cvar| {
            let certificate =
                evaluate_cvar_certificate(cvar, solution, config.feasibility_tolerance)
                    .map_err(|err| err.to_string())?;
            if !certificate.satisfied {
                return Err(format!(
                    "solution does not satisfy CVaR constraint `{}`",
                    cvar.name
                ));
            }
            Ok(certificate)
        })
        .collect()
}

fn standalone_economics_response(
    policy: &DecisionEconomicsPolicy,
) -> Result<NornOptimizationResponse, Refusal> {
    let mut map = BTreeMap::new();
    map.insert("status".to_owned(), JsonValue::String("ok".to_owned()));
    map.insert("economicsPolicy".to_owned(), policy.to_json());
    let bytes = canonical_json_of(&JsonValue::Object(map)).map_err(Refusal::host)?;
    let canonical = String::from_utf8(bytes).map_err(Refusal::host)?;
    Ok(NornOptimizationResponse {
        status: "ok".to_owned(),
        problem_sha256: None,
        solver_version: None,
        stages: None,
        objective_value: None,
        solution: None,
        optimality_gap: None,
        max_constraint_violation: None,
        total_simplex_iterations: None,
        total_bnb_nodes: None,
        economics_policy: Some(project_economics_policy(policy)),
        cvar_certificates: None,
        receipt_sha256: None,
        canonical_json: Some(canonical),
    })
}

pub(super) fn receipt_to_response(
    receipt: &OptimizationReceipt,
    session_json: Option<String>,
) -> Result<NornOptimizationResponse, Refusal> {
    if receipt.status != SolveStatus::Optimal {
        let (code, category) = match receipt.status {
            SolveStatus::Infeasible => {
                ("optimize.solver.infeasible", RefusalCategory::Precondition)
            }
            SolveStatus::Unbounded => ("optimize.solver.unbounded", RefusalCategory::Precondition),
            SolveStatus::WorkBudgetExhausted => (
                "optimize.solver.work_budget_exhausted",
                RefusalCategory::Limit,
            ),
            SolveStatus::Optimal => ("optimize.solver.optimal", RefusalCategory::Precondition),
        };
        return Err(Refusal::new(
            StatusCode::UNPROCESSABLE_ENTITY,
            code,
            format!(
                "optimization terminated with status `{}`",
                receipt.status.as_str()
            ),
            format!(
                "solver terminated without an optimal solution (receiptSha256: {})",
                receipt.receipt_sha256
            ),
        )
        .with_category(category));
    }

    let canonical = if let Some(json) = session_json {
        json
    } else {
        let bytes = receipt.to_canonical_json_bytes().map_err(Refusal::host)?;
        String::from_utf8(bytes).map_err(Refusal::host)?
    };
    Ok(NornOptimizationResponse {
        status: receipt.status.as_str().to_owned(),
        problem_sha256: Some(receipt.problem_sha256.clone()),
        solver_version: Some(receipt.solver_version.clone()),
        stages: Some(receipt.stages.iter().map(project_stage_receipt).collect()),
        objective_value: receipt.objective_value,
        solution: Some(receipt.solution.clone()),
        optimality_gap: receipt.optimality_gap,
        max_constraint_violation: Some(receipt.max_constraint_violation),
        total_simplex_iterations: Some(receipt.total_simplex_iterations.to_string()),
        total_bnb_nodes: Some(receipt.total_bnb_nodes.to_string()),
        economics_policy: receipt
            .economics_policy
            .as_ref()
            .map(project_economics_policy),
        cvar_certificates: Some(
            receipt
                .cvar_certificates
                .iter()
                .map(project_cvar_certificate)
                .collect(),
        ),
        receipt_sha256: Some(receipt.receipt_sha256.clone()),
        canonical_json: Some(canonical),
    })
}

fn project_stage_receipt(stage: &LexicographicStageReceipt) -> NornOptimizationStageReceipt {
    NornOptimizationStageReceipt {
        tier: stage.tier.as_str().to_owned(),
        label: stage.label.clone(),
        status: stage.status.as_str().to_owned(),
        objective_value: stage.objective_value,
        locked_tolerance: stage.locked_tolerance,
        simplex_iterations: stage.simplex_iterations.to_string(),
        bnb_nodes_explored: stage.bnb_nodes_explored.to_string(),
    }
}

fn project_economics_policy(policy: &DecisionEconomicsPolicy) -> NornDecisionEconomicsPolicy {
    match &policy.kind {
        EconomicsPolicyKind::BayesOptimalThreshold {
            false_positive_cost,
            false_negative_cost,
            threshold,
        } => NornDecisionEconomicsPolicy {
            decision_id: policy.decision_id.clone(),
            kind: "bayes_optimal_threshold".to_owned(),
            false_positive_cost: Some(*false_positive_cost),
            false_negative_cost: Some(*false_negative_cost),
            threshold: Some(*threshold),
            underage_cost: None,
            overage_cost: None,
            critical_fractile: None,
            tier: None,
            enforced_value: None,
            overrides_expected_cost_value: None,
            rationale: None,
        },
        EconomicsPolicyKind::NewsvendorQuantile {
            underage_cost,
            overage_cost,
            critical_fractile,
        } => NornDecisionEconomicsPolicy {
            decision_id: policy.decision_id.clone(),
            kind: "newsvendor_quantile".to_owned(),
            false_positive_cost: None,
            false_negative_cost: None,
            threshold: None,
            underage_cost: Some(*underage_cost),
            overage_cost: Some(*overage_cost),
            critical_fractile: Some(*critical_fractile),
            tier: None,
            enforced_value: None,
            overrides_expected_cost_value: None,
            rationale: None,
        },
        EconomicsPolicyKind::LexicographicSafetyFloor {
            tier,
            enforced_value,
            overrides_expected_cost_value,
            rationale,
        } => NornDecisionEconomicsPolicy {
            decision_id: policy.decision_id.clone(),
            kind: "lexicographic_safety_floor".to_owned(),
            false_positive_cost: None,
            false_negative_cost: None,
            threshold: None,
            underage_cost: None,
            overage_cost: None,
            critical_fractile: None,
            tier: Some(tier.as_str().to_owned()),
            enforced_value: Some(*enforced_value),
            overrides_expected_cost_value: *overrides_expected_cost_value,
            rationale: Some(rationale.clone()),
        },
    }
}

fn project_cvar_certificate(cert: &CvarCertificate) -> NornCvarCertificate {
    NornCvarCertificate {
        constraint_name: cert.constraint_name.clone(),
        alpha_bps: cert.alpha_bps,
        max_tail_loss: cert.max_tail_loss,
        var_estimate: cert.var_estimate,
        realized_cvar: cert.realized_cvar,
        scenario_count: cert.scenario_count.to_string(),
        worst_scenario_loss: cert.worst_scenario_loss,
        satisfied: cert.satisfied,
    }
}
