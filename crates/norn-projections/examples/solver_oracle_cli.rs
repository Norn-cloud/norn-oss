//! JSON CLI harness invoking the Ring-0 deterministic LP/MILP/CVaR solver
//! (`norn_projections::optimization`) for cross-oracle differential verification.

use std::collections::BTreeMap;
use std::io::{self, Read as _, Write as _};
use std::process::ExitCode;

use norn_projections::{
    ConstraintSense, CvarConstraint, DecisionVariable, LexicographicProblem, LexicographicStage,
    LinearConstraint, LinearObjective, LinearProgram, MilpProblem, ObjectiveSense, PriorityTier,
    ScenarioDraw, SolveOutcome, SolverConfig, VariableKind, evaluate_cvar_certificate,
    lower_cvar_into_milp, solve_lexicographic, solve_lp, solve_milp,
};
use serde_json::{Map, Value, json};

fn main() -> ExitCode {
    match run() {
        Ok(output) => {
            let mut stdout = io::stdout().lock();
            if writeln!(stdout, "{output}").is_err() {
                return ExitCode::FAILURE;
            }
            ExitCode::SUCCESS
        }
        Err(message) => {
            let mut stderr = io::stderr().lock();
            let _written = writeln!(stderr, "solver_oracle_cli: {message}");
            ExitCode::FAILURE
        }
    }
}

fn run() -> Result<String, String> {
    let mut raw = String::new();
    io::stdin()
        .read_to_string(&mut raw)
        .map_err(|err| format!("failed to read stdin: {err}"))?;
    let input: Value =
        serde_json::from_str(&raw).map_err(|err| format!("invalid JSON request: {err}"))?;
    let kind = req_str(&input, "kind")?;
    let config = parse_config(input.get("config"))?;
    let response = match kind {
        "lp" => execute_lp(&input, &config)?,
        "milp" => execute_milp(&input, &config)?,
        "lexicographic" => execute_lexicographic(&input, &config)?,
        other => return Err(format!("unsupported problem kind `{other}`")),
    };
    serde_json::to_string(&response).map_err(|err| format!("failed to serialize output: {err}"))
}

fn execute_lp(input: &Value, config: &SolverConfig) -> Result<Value, String> {
    let lp = LinearProgram {
        variables: parse_variables(input.get("variables"))?,
        constraints: parse_constraints(input.get("constraints"))?,
        objective: parse_objective(input.get("objective"))?,
    };
    let hash = lp.problem_sha256().map_err(|err| err.to_string())?;
    let outcome = solve_lp(&lp, config).map_err(|err| err.to_string())?;
    Ok(encode_outcome(&outcome, &hash, &[]))
}

fn execute_milp(input: &Value, config: &SolverConfig) -> Result<Value, String> {
    let mut milp = MilpProblem {
        variables: parse_variables(input.get("variables"))?,
        constraints: parse_constraints(input.get("constraints"))?,
        objective: parse_objective(input.get("objective"))?,
    };
    let cvars = parse_cvar_list(input.get("cvarConstraints"))?;
    for cvar in &cvars {
        lower_cvar_into_milp(&mut milp, cvar).map_err(|err| err.to_string())?;
    }
    let hash = milp.problem_sha256().map_err(|err| err.to_string())?;
    let outcome = solve_milp(&milp, config).map_err(|err| err.to_string())?;
    let mut certs = Vec::with_capacity(cvars.len());
    if !outcome.solution.is_empty() {
        for cvar in &cvars {
            let cert = evaluate_cvar_certificate(cvar, &outcome.solution, 1e-6)
                .map_err(|err| err.to_string())?;
            certs.push(json!({
                "constraintName": cert.constraint_name,
                "alphaBps": cert.alpha_bps,
                "maxTailLoss": cert.max_tail_loss,
                "varEstimate": cert.var_estimate,
                "realizedCvar": cert.realized_cvar,
                "scenarioCount": cert.scenario_count,
                "worstScenarioLoss": cert.worst_scenario_loss,
                "satisfied": cert.satisfied,
            }));
        }
    }
    Ok(encode_outcome(&outcome, &hash, &certs))
}

fn execute_lexicographic(input: &Value, config: &SolverConfig) -> Result<Value, String> {
    let variables = parse_variables(input.get("variables"))?;
    let constraints = parse_constraints(input.get("constraints"))?;
    let stages_val = input
        .get("stages")
        .and_then(Value::as_array)
        .ok_or_else(|| "missing `stages` array".to_owned())?;
    let mut stages = Vec::with_capacity(stages_val.len());
    for entry in stages_val {
        let tier = parse_tier(req_str(entry, "tier")?)?;
        let label = req_str(entry, "label")?.to_owned();
        let objective = parse_objective(entry.get("objective"))?;
        let epsilon_tolerance = opt_f64(entry, "epsilonTolerance")?.unwrap_or(0.0);
        stages.push(LexicographicStage {
            tier,
            label,
            objective,
            epsilon_tolerance,
        });
    }
    let problem = LexicographicProblem {
        variables,
        constraints,
        stages,
    };
    let hash = problem.problem_sha256().map_err(|err| err.to_string())?;
    let outcome = solve_lexicographic(&problem, config).map_err(|err| err.to_string())?;
    let stage_rows: Vec<Value> = outcome
        .stages
        .iter()
        .map(|st| {
            json!({
                "tier": st.tier.as_str(),
                "label": st.label,
                "status": st.status.as_str(),
                "objectiveValue": st.objective_value,
                "lockedTolerance": st.locked_tolerance,
                "simplexIterations": st.simplex_iterations,
                "bnbNodesExplored": st.bnb_nodes_explored,
            })
        })
        .collect();
    Ok(json!({
        "status": outcome.status.as_str(),
        "problemSha256": hash,
        "stages": stage_rows,
        "solution": outcome.solution,
        "maxConstraintViolation": outcome.max_constraint_violation,
        "simplexIterations": outcome.total_simplex_iterations,
        "bnbNodesExplored": outcome.total_bnb_nodes,
    }))
}

fn encode_outcome(outcome: &SolveOutcome, hash: &str, cvar_certs: &[Value]) -> Value {
    json!({
        "status": outcome.status.as_str(),
        "problemSha256": hash,
        "objectiveValue": outcome.objective_value,
        "solution": outcome.solution,
        "optimalityGap": outcome.optimality_gap,
        "maxConstraintViolation": outcome.max_constraint_violation,
        "simplexIterations": outcome.simplex_iterations,
        "bnbNodesExplored": outcome.bnb_nodes_explored,
        "cvarCertificates": cvar_certs,
    })
}

fn parse_config(value: Option<&Value>) -> Result<SolverConfig, String> {
    let mut cfg = SolverConfig::default();
    let Some(obj) = value else {
        return Ok(cfg);
    };
    if let Some(iters) = obj.get("maxSimplexIterations").and_then(Value::as_u64) {
        cfg.max_simplex_iterations =
            usize::try_from(iters).map_err(|err| format!("invalid maxSimplexIterations: {err}"))?;
    }
    if let Some(nodes) = obj.get("maxBnbNodes").and_then(Value::as_u64) {
        cfg.max_bnb_nodes =
            usize::try_from(nodes).map_err(|err| format!("invalid maxBnbNodes: {err}"))?;
    }
    if let Some(tol) = opt_f64(obj, "feasibilityTolerance")? {
        cfg.feasibility_tolerance = tol;
    }
    if let Some(tol) = opt_f64(obj, "integralityTolerance")? {
        cfg.integrality_tolerance = tol;
    }
    if let Some(tol) = opt_f64(obj, "optimalityTolerance")? {
        cfg.optimality_tolerance = tol;
    }
    Ok(cfg)
}

fn parse_variables(value: Option<&Value>) -> Result<Vec<DecisionVariable>, String> {
    let entries = value
        .and_then(Value::as_array)
        .ok_or_else(|| "missing `variables` array".to_owned())?;
    let mut vars = Vec::with_capacity(entries.len());
    for item in entries {
        let name = req_str(item, "name")?.to_owned();
        let kind = match req_str(item, "kind")? {
            "continuous" => VariableKind::Continuous,
            "integer" => VariableKind::Integer,
            "binary" => VariableKind::Binary,
            other => return Err(format!("unknown variable kind `{other}`")),
        };
        let default_lo = 0.0;
        let default_hi = match kind {
            VariableKind::Binary => 1.0,
            VariableKind::Continuous | VariableKind::Integer => f64::INFINITY,
        };
        let lower = parse_bound(item.get("lower"), default_lo)?;
        let upper = parse_bound(item.get("upper"), default_hi)?;
        vars.push(DecisionVariable {
            name,
            kind,
            lower,
            upper,
        });
    }
    Ok(vars)
}

fn parse_bound(value: Option<&Value>, default: f64) -> Result<f64, String> {
    match value {
        None | Some(Value::Null) => Ok(default),
        Some(Value::Number(num)) => num
            .as_f64()
            .ok_or_else(|| "non-representable numeric bound".to_owned()),
        Some(Value::String(text)) => match text.as_str() {
            "inf" | "+inf" | "Infinity" => Ok(f64::INFINITY),
            "-inf" | "-Infinity" => Ok(f64::NEG_INFINITY),
            other => Err(format!("unsupported bound string `{other}`")),
        },
        Some(other) => Err(format!("invalid bound value `{other}`")),
    }
}

fn parse_constraints(value: Option<&Value>) -> Result<Vec<LinearConstraint>, String> {
    let Some(entries) = value.and_then(Value::as_array) else {
        return Ok(Vec::new());
    };
    let mut out = Vec::with_capacity(entries.len());
    for item in entries {
        let name = req_str(item, "name")?.to_owned();
        let sense = match req_str(item, "sense")? {
            "le" => ConstraintSense::Le,
            "ge" => ConstraintSense::Ge,
            "eq" => ConstraintSense::Eq,
            other => return Err(format!("unknown constraint sense `{other}`")),
        };
        let rhs = req_f64(item, "rhs")?;
        let terms = parse_terms(item.get("terms"))?;
        out.push(LinearConstraint {
            name,
            terms,
            sense,
            rhs,
        });
    }
    Ok(out)
}

fn parse_objective(value: Option<&Value>) -> Result<LinearObjective, String> {
    let obj = value.ok_or_else(|| "missing `objective` object".to_owned())?;
    let sense = match req_str(obj, "sense")? {
        "minimize" => ObjectiveSense::Minimize,
        "maximize" => ObjectiveSense::Maximize,
        other => return Err(format!("unknown objective sense `{other}`")),
    };
    let terms = parse_terms(obj.get("terms"))?;
    let constant = opt_f64(obj, "constant")?.unwrap_or(0.0);
    Ok(LinearObjective {
        sense,
        terms,
        constant,
    })
}

fn parse_cvar_list(value: Option<&Value>) -> Result<Vec<CvarConstraint>, String> {
    let Some(entries) = value.and_then(Value::as_array) else {
        return Ok(Vec::new());
    };
    let mut out = Vec::with_capacity(entries.len());
    for item in entries {
        let name = req_str(item, "name")?.to_owned();
        let alpha_raw = item
            .get("alphaBps")
            .and_then(Value::as_u64)
            .ok_or_else(|| "missing `alphaBps` integer".to_owned())?;
        let alpha_bps =
            u16::try_from(alpha_raw).map_err(|err| format!("invalid alphaBps: {err}"))?;
        let max_tail_loss = req_f64(item, "maxTailLoss")?;
        let scenarios_val = item
            .get("scenarios")
            .and_then(Value::as_array)
            .ok_or_else(|| "missing `scenarios` array".to_owned())?;
        let mut scenarios = Vec::with_capacity(scenarios_val.len());
        for draw in scenarios_val {
            scenarios.push(ScenarioDraw {
                scenario_id: req_str(draw, "scenarioId")?.to_owned(),
                probability: req_f64(draw, "probability")?,
                coefficients: parse_terms(draw.get("coefficients"))?,
                rhs: opt_f64(draw, "rhs")?.unwrap_or(0.0),
            });
        }
        out.push(CvarConstraint {
            name,
            alpha_bps,
            max_tail_loss,
            scenarios,
        });
    }
    Ok(out)
}

fn parse_tier(raw: &str) -> Result<PriorityTier, String> {
    match raw {
        "constitutional_hard" => Ok(PriorityTier::ConstitutionalHard),
        "safety_harm_floor" => Ok(PriorityTier::SafetyHarmFloor),
        "legal_normative" => Ok(PriorityTier::LegalNormative),
        "strategic_mission" => Ok(PriorityTier::StrategicMission),
        "operational_target" => Ok(PriorityTier::OperationalTarget),
        other => Err(format!("unknown priority tier `{other}`")),
    }
}

fn parse_terms(value: Option<&Value>) -> Result<BTreeMap<String, f64>, String> {
    let map: &Map<String, Value> = value
        .and_then(Value::as_object)
        .ok_or_else(|| "missing linear terms map".to_owned())?;
    let mut terms = BTreeMap::new();
    for (var, coeff) in map {
        let val = coeff
            .as_f64()
            .ok_or_else(|| format!("non-numeric coefficient for `{var}`"))?;
        terms.insert(var.clone(), val);
    }
    Ok(terms)
}

fn req_str<'a>(obj: &'a Value, key: &str) -> Result<&'a str, String> {
    obj.get(key)
        .and_then(Value::as_str)
        .ok_or_else(|| format!("missing string field `{key}`"))
}

fn req_f64(obj: &Value, key: &str) -> Result<f64, String> {
    obj.get(key)
        .and_then(Value::as_f64)
        .ok_or_else(|| format!("missing numeric field `{key}`"))
}

fn opt_f64(obj: &Value, key: &str) -> Result<Option<f64>, String> {
    match obj.get(key) {
        None | Some(Value::Null) => Ok(None),
        Some(Value::Number(num)) => num
            .as_f64()
            .map(Some)
            .ok_or_else(|| format!("non-representable numeric field `{key}`")),
        Some(other) => Err(format!("field `{key}` must be numeric, got `{other}`")),
    }
}
