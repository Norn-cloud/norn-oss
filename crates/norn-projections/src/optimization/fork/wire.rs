//! Shared JSON contract for the HTTP and WASM optimization sessions.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

use norn_ir::JsonValue;
use norn_ir::canonical::{canonical_json_of, domain_hash_hex};

use super::super::{DecisionVariable, LinearObjective};
use super::{
    BoundOverride, ConstraintSense, LinearConstraint, MilpProblem, ObjectiveSense,
    OptimizationForkOverlay, OptimizationForkResult, OptimizationObjectBindings,
    OptimizationReceipt, SolveError, SolvedBasePlan, SolverConfig, VariableKind, invalid,
};

/// Maximum variables accepted by the HTTP and WASM session transports.
pub const MAX_FORK_VARIABLES: usize = 256;
/// Maximum rows in an effective HTTP or WASM session plan.
pub const MAX_FORK_CONSTRAINTS: usize = 512;

const BASE_DOMAIN: &[u8] = b"norn.optimization-base-plan.v1\0";

/// A single-objective LP or MILP session request shared by the HTTP and WASM transports.
pub struct BasePlanRequest {
    problem: MilpProblem,
    is_milp: bool,
    bindings: OptimizationObjectBindings,
    config: SolverConfig,
}

impl BasePlanRequest {
    /// Content address of a base request, including object bindings, solver config and declaration order.
    pub fn digest_of(json: &JsonValue) -> Result<String, SolveError> {
        domain_hash_hex(BASE_DOMAIN, json)
            .map_err(|error| SolveError::Canonicalization(error.to_string()))
    }

    /// Parse the shared wire contract. Variables and rows use the ordinary optimization request shape.
    /// Optional `objectVariables` and `objectConstraints` map object IDs to arrays of names.
    pub fn from_json(json: &JsonValue) -> Result<Self, SolveError> {
        let fields = fields(
            json,
            &[
                "kind",
                "variables",
                "constraints",
                "objective",
                "objectVariables",
                "objectConstraints",
                "config",
            ],
        )?;
        let vars = array(fields.get("variables"))?;
        let rows = array(fields.get("constraints"))?;
        if vars.len() > MAX_FORK_VARIABLES || rows.len() > MAX_FORK_CONSTRAINTS {
            return Err(invalid(
                "base plan exceeds the variable or constraint limit",
            ));
        }
        let variables = vars.iter().map(variable).collect::<Result<Vec<_>, _>>()?;
        let is_milp = match fields.get("kind").map(text).transpose()? {
            Some("lp") => false,
            Some("milp") => true,
            None => variables
                .iter()
                .any(|variable| variable.kind != VariableKind::Continuous),
            Some(kind) => {
                return Err(invalid(format!(
                    "unsupported session problem kind `{kind}`"
                )));
            }
        };
        Ok(Self {
            problem: MilpProblem {
                variables,
                constraints: rows.iter().map(constraint).collect::<Result<_, _>>()?,
                objective: objective(
                    fields
                        .get("objective")
                        .ok_or_else(|| invalid("missing objective"))?,
                )?,
            },
            is_milp,
            bindings: OptimizationObjectBindings {
                variables: bindings(fields.get("objectVariables"))?,
                constraints: bindings(fields.get("objectConstraints"))?,
            },
            config: solver_config(fields.get("config"))?,
        })
    }

    /// Compile and solve the retained base.
    pub fn solve(self) -> Result<Arc<SolvedBasePlan>, SolveError> {
        SolvedBasePlan::solve(self.problem, self.is_milp, &self.bindings, self.config)
    }
}

impl OptimizationForkOverlay {
    /// Parse a sparse overlay. Keys are camel case and constraint shapes match base rows.
    pub fn from_json(json: &JsonValue) -> Result<Self, SolveError> {
        let fields = fields(
            json,
            &[
                "rhsOverrides",
                "boundOverrides",
                "weightOverrides",
                "extraConstraints",
                "maskedObjectIds",
            ],
        )?;
        let extra = array(fields.get("extraConstraints"))?;
        let masks = array(fields.get("maskedObjectIds"))?;
        let bounds = optional_object(fields.get("boundOverrides"))?;
        let rhs = optional_object(fields.get("rhsOverrides"))?;
        let weights = optional_object(fields.get("weightOverrides"))?;
        if extra.len() > MAX_FORK_CONSTRAINTS
            || rhs.len() > MAX_FORK_CONSTRAINTS
            || bounds.len() > MAX_FORK_VARIABLES
            || weights.len() > MAX_FORK_VARIABLES
            || masks.len() > MAX_FORK_VARIABLES
        {
            return Err(invalid("overlay exceeds the variable or constraint limit"));
        }
        Ok(Self {
            rhs_overrides: numbers(rhs)?,
            bound_overrides: bounds
                .iter()
                .map(|(name, value)| {
                    let bound = self::fields(value, &["lower", "upper"])?;
                    Ok((
                        name.clone(),
                        BoundOverride {
                            lower: bound.get("lower").map(bound_number).transpose()?,
                            upper: bound.get("upper").map(bound_number).transpose()?,
                        },
                    ))
                })
                .collect::<Result<_, _>>()?,
            weight_overrides: numbers(weights)?,
            extra_constraints: extra.iter().map(constraint).collect::<Result<_, _>>()?,
            masked_object_ids: masks
                .iter()
                .map(|value| text(value).map(str::to_owned))
                .collect::<Result<BTreeSet<_>, _>>()?,
        })
    }
}

/// Encode the canonical session reply. The nested receipt retains its existing digest contract.
pub fn session_json(
    digest: &str,
    receipt: &OptimizationReceipt,
    fork: Option<&OptimizationForkResult>,
) -> Result<String, SolveError> {
    let mut reply = BTreeMap::from([
        (
            "basePlanSha256".to_owned(),
            JsonValue::String(digest.to_owned()),
        ),
        ("receipt".to_owned(), receipt.to_json()),
    ]);
    if let Some(result) = fork {
        let diff = result.diff.as_ref().map_or(JsonValue::Null, |diff| {
            let changed = diff
                .changed_variables
                .iter()
                .map(|(name, change)| {
                    (
                        name.clone(),
                        JsonValue::Object(BTreeMap::from([
                            ("before".to_owned(), JsonValue::Number(change.before)),
                            ("after".to_owned(), JsonValue::Number(change.after)),
                        ])),
                    )
                })
                .collect();
            JsonValue::Object(BTreeMap::from([
                (
                    "objectiveDelta".to_owned(),
                    JsonValue::Number(diff.objective_delta),
                ),
                ("changedVariables".to_owned(), JsonValue::Object(changed)),
                (
                    "newlyBindingConstraints".to_owned(),
                    JsonValue::Array(
                        diff.newly_binding_constraints
                            .iter()
                            .cloned()
                            .map(JsonValue::String)
                            .collect(),
                    ),
                ),
            ]))
        });
        reply.insert("diff".to_owned(), diff);
    }
    let bytes = canonical_json_of(&JsonValue::Object(reply))
        .map_err(|error| SolveError::Canonicalization(error.to_string()))?;
    String::from_utf8(bytes).map_err(|error| SolveError::Canonicalization(error.to_string()))
}

fn variable(json: &JsonValue) -> Result<DecisionVariable, SolveError> {
    let fields = fields(json, &["name", "kind", "lower", "upper"])?;
    let kind = match fields
        .get("kind")
        .map(text)
        .transpose()?
        .unwrap_or("continuous")
        .to_ascii_lowercase()
        .as_str()
    {
        "continuous" => VariableKind::Continuous,
        "integer" => VariableKind::Integer,
        "binary" => VariableKind::Binary,
        other => return Err(invalid(format!("unknown variable kind `{other}`"))),
    };
    Ok(DecisionVariable {
        name: required_text(fields, "name")?.to_owned(),
        kind,
        lower: fields
            .get("lower")
            .map(bound_number)
            .transpose()?
            .unwrap_or(0.0),
        upper: fields
            .get("upper")
            .map(bound_number)
            .transpose()?
            .unwrap_or(if kind == VariableKind::Binary {
                1.0
            } else {
                f64::INFINITY
            }),
    })
}

fn constraint(json: &JsonValue) -> Result<LinearConstraint, SolveError> {
    let fields = fields(json, &["name", "terms", "sense", "rhs"])?;
    let sense = match required_text(fields, "sense")?
        .to_ascii_lowercase()
        .as_str()
    {
        "le" | "<=" => ConstraintSense::Le,
        "ge" | ">=" => ConstraintSense::Ge,
        "eq" | "=" => ConstraintSense::Eq,
        other => return Err(invalid(format!("unknown constraint sense `{other}`"))),
    };
    Ok(LinearConstraint {
        name: required_text(fields, "name")?.to_owned(),
        terms: numbers(optional_object(fields.get("terms"))?)?,
        sense,
        rhs: number(fields.get("rhs").ok_or_else(|| invalid("missing RHS"))?)?,
    })
}

fn objective(json: &JsonValue) -> Result<LinearObjective, SolveError> {
    let fields = fields(json, &["terms", "sense", "constant"])?;
    let sense = match required_text(fields, "sense")?
        .to_ascii_lowercase()
        .as_str()
    {
        "maximize" | "max" => ObjectiveSense::Maximize,
        "minimize" | "min" => ObjectiveSense::Minimize,
        other => return Err(invalid(format!("unknown objective sense `{other}`"))),
    };
    Ok(LinearObjective {
        terms: numbers(optional_object(fields.get("terms"))?)?,
        sense,
        constant: fields
            .get("constant")
            .map(number)
            .transpose()?
            .unwrap_or(0.0),
    })
}

fn solver_config(json: Option<&JsonValue>) -> Result<SolverConfig, SolveError> {
    let config = SolverConfig::default();
    let Some(json) = json else { return Ok(config) };
    let values = fields(
        json,
        &[
            "maxSimplexIterations",
            "maxBnbNodes",
            "feasibilityTolerance",
            "integralityTolerance",
            "optimalityTolerance",
        ],
    )?;
    Ok(SolverConfig {
        max_simplex_iterations: budget(
            values.get("maxSimplexIterations"),
            config.max_simplex_iterations,
        )?,
        max_bnb_nodes: budget(values.get("maxBnbNodes"), config.max_bnb_nodes)?,
        feasibility_tolerance: tolerance(
            values.get("feasibilityTolerance"),
            config.feasibility_tolerance,
            1.0,
        )?,
        integrality_tolerance: tolerance(
            values.get("integralityTolerance"),
            config.integrality_tolerance,
            config.integrality_tolerance.next_up(),
        )?,
        optimality_tolerance: tolerance(
            values.get("optimalityTolerance"),
            config.optimality_tolerance,
            1.0,
        )?,
    })
}

fn budget(json: Option<&JsonValue>, limit: usize) -> Result<usize, SolveError> {
    let Some(json) = json else { return Ok(limit) };
    let value = number(json)?;
    if value <= 0.0 || value.fract() != 0.0 {
        return Err(invalid("solver budgets must be positive integers"));
    }
    #[allow(
        clippy::cast_possible_truncation,
        clippy::cast_sign_loss,
        clippy::as_conversions,
        reason = "positive integral input is clamped before converting to usize"
    )]
    Ok((value.min(f64::from(u32::try_from(limit).unwrap_or(u32::MAX)))) as usize)
}

fn tolerance(json: Option<&JsonValue>, default: f64, upper: f64) -> Result<f64, SolveError> {
    let value = json.map(number).transpose()?.unwrap_or(default);
    if value <= 0.0 || value >= upper {
        return Err(invalid("solver tolerance is out of range"));
    }
    Ok(value)
}

fn bindings(json: Option<&JsonValue>) -> Result<BTreeMap<String, Vec<String>>, SolveError> {
    optional_object(json)?
        .iter()
        .map(|(id, members)| {
            let names = array(Some(members))?
                .iter()
                .map(|value| text(value).map(str::to_owned))
                .collect::<Result<_, _>>()?;
            Ok((id.clone(), names))
        })
        .collect()
}

fn fields<'a>(
    json: &'a JsonValue,
    allowed: &[&str],
) -> Result<&'a BTreeMap<String, JsonValue>, SolveError> {
    let map = json
        .as_object()
        .ok_or_else(|| invalid("expected an object"))?;
    if let Some(name) = map.keys().find(|name| !allowed.contains(&name.as_str())) {
        return Err(invalid(format!("unknown field `{name}`")));
    }
    Ok(map)
}

fn optional_object(json: Option<&JsonValue>) -> Result<&BTreeMap<String, JsonValue>, SolveError> {
    static EMPTY: BTreeMap<String, JsonValue> = BTreeMap::new();
    json.map_or(Ok(&EMPTY), |json| {
        json.as_object()
            .ok_or_else(|| invalid("expected an object"))
    })
}

fn array(json: Option<&JsonValue>) -> Result<&[JsonValue], SolveError> {
    json.map_or(Ok(&[]), |json| {
        json.as_array().ok_or_else(|| invalid("expected an array"))
    })
}

fn required_text<'a>(
    fields: &'a BTreeMap<String, JsonValue>,
    name: &str,
) -> Result<&'a str, SolveError> {
    text(
        fields
            .get(name)
            .ok_or_else(|| invalid(format!("missing field `{name}`")))?,
    )
}

fn text(json: &JsonValue) -> Result<&str, SolveError> {
    json.as_string().ok_or_else(|| invalid("expected a string"))
}

fn number(json: &JsonValue) -> Result<f64, SolveError> {
    if let JsonValue::Number(value) = json
        && value.is_finite()
    {
        return Ok(*value);
    }
    Err(invalid("expected a finite number"))
}

fn numbers(map: &BTreeMap<String, JsonValue>) -> Result<BTreeMap<String, f64>, SolveError> {
    map.iter()
        .map(|(key, value)| Ok((key.clone(), number(value)?)))
        .collect()
}

fn bound_number(json: &JsonValue) -> Result<f64, SolveError> {
    if let JsonValue::String(value) = json {
        match value.trim().to_ascii_lowercase().as_str() {
            "inf" | "+inf" | "infinity" | "+infinity" => return Ok(f64::INFINITY),
            "-inf" | "-infinity" => return Ok(f64::NEG_INFINITY),
            _ => {}
        }
    }
    number(json)
}
