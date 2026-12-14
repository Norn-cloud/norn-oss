//! Browser optimization previews backed by a retained numeric base plan,
//! objective route policy, and pre-compiled Tier-0 linear sensitivity patches.

use std::cell::RefCell;
use std::collections::BTreeMap;
use std::sync::Arc;

use norn_ir::JsonValue;
use norn_projections::optimization::solver::fork::{
    BasePlanRequest, DEFAULT_FRAME_BUDGET_MS, MAX_FORK_CONSTRAINTS, OptimizationForkOverlay,
    OptimizationForkResult, OptimizationRoutePolicy, ProblemStructure, RowSensitivity,
    SensitivityEvaluation, SolvedBasePlan, VariableChange, session_json,
};
use serde::Serialize;

struct PreviewBase {
    input: String,
    digest: String,
    plan: Arc<SolvedBasePlan>,
}

thread_local! {
    static BASE: RefCell<Option<PreviewBase>> = const { RefCell::new(None) };
}

#[derive(Serialize)]
#[serde(untagged)]
enum BoundWire {
    Number(f64),
    Text(&'static str),
}

impl BoundWire {
    fn from_f64(value: f64) -> Self {
        if value.is_infinite() {
            if value.is_sign_positive() {
                Self::Text("inf")
            } else {
                Self::Text("-inf")
            }
        } else {
            Self::Number(value)
        }
    }
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct StructureWire {
    n_vars: usize,
    n_constraints: usize,
    nnz: usize,
    n_integer_vars: usize,
}

impl From<ProblemStructure> for StructureWire {
    fn from(s: ProblemStructure) -> Self {
        Self {
            n_vars: s.n_vars,
            n_constraints: s.n_constraints,
            nnz: s.nnz,
            n_integer_vars: s.n_integer_vars,
        }
    }
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct RoutePolicyReply<'a> {
    base_plan_sha256: &'a str,
    route: &'static str,
    within_sensitivity_box: bool,
    frame_budget_ms: f64,
    structure: StructureWire,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct RowSensitivityWire<'a> {
    row_index: usize,
    name: &'a str,
    base_rhs: f64,
    rhs_min: BoundWire,
    rhs_max: BoundWire,
    objective_rate: f64,
}

impl<'a> From<&'a RowSensitivity> for RowSensitivityWire<'a> {
    fn from(row: &'a RowSensitivity) -> Self {
        Self {
            row_index: row.row_index,
            name: &row.row_name,
            base_rhs: row.base_rhs,
            rhs_min: BoundWire::from_f64(row.rhs_min),
            rhs_max: BoundWire::from_f64(row.rhs_max),
            objective_rate: row.objective_rate,
        }
    }
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct SensitivityMetaReply<'a> {
    base_plan_sha256: &'a str,
    route: &'static str,
    frame_budget_ms: f64,
    structure: StructureWire,
    has_sensitivity_patch: bool,
    rows: Vec<RowSensitivityWire<'a>>,
}

#[derive(Serialize)]
struct VariableChangeWire {
    before: f64,
    after: f64,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct ForkDiffWire {
    objective_delta: f64,
    changed_variables: BTreeMap<String, VariableChangeWire>,
    newly_binding_constraints: Vec<String>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct Tier0Reply<'a> {
    base_plan_sha256: &'a str,
    route: &'static str,
    exact: bool,
    objective_value: f64,
    #[serde(flatten)]
    diff: ForkDiffWire,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct Tier1Reply<'a> {
    base_plan_sha256: &'a str,
    route: &'static str,
    exact: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    objective_value: Option<f64>,
    #[serde(flatten, skip_serializing_if = "Option::is_none")]
    diff: Option<ForkDiffWire>,
    receipt_sha256: String,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct EscalatedReply<'a> {
    base_plan_sha256: &'a str,
    route: &'static str,
    requires_server: bool,
}

/// Compile and retain one LP or MILP base per WASM instance. Returns a JSON
/// envelope with `basePlanSha256` and the canonical `receipt`, or an `error`.
#[cfg_attr(target_arch = "wasm32", wasm_bindgen::prelude::wasm_bindgen)]
#[must_use]
pub fn optimize_preview(request_json: &str) -> String {
    encode(BASE.with_borrow_mut(|cache| {
        let base = get_base(cache, request_json)?;
        session_json(&base.digest, base.plan.receipt(), None).map_err(|error| error.to_string())
    }))
}

/// Apply a JSON overlay to a retained base. Pass the digest from
/// [`optimize_preview`] or the original base request JSON. Returns the same
/// envelope as an HTTP session fork, including the `diff`.
#[cfg_attr(target_arch = "wasm32", wasm_bindgen::prelude::wasm_bindgen)]
#[must_use]
pub fn optimize_fork_preview(base_json: &str, overlay_json: &str) -> String {
    encode(BASE.with_borrow_mut(|cache| {
        let overlay = parse(overlay_json)?;
        let overlay =
            OptimizationForkOverlay::from_json(&overlay).map_err(|error| error.to_string())?;
        let base = get_base(cache, base_json)?;
        if base
            .plan
            .constraint_count()
            .saturating_add(overlay.extra_constraints.len())
            > MAX_FORK_CONSTRAINTS
        {
            return Err("fork exceeds the effective constraint limit".to_owned());
        }
        let result = base
            .plan
            .fork(&overlay)
            .map_err(|error| error.to_string())?;
        session_json(&base.digest, &result.receipt, Some(&result))
            .map_err(|error| error.to_string())
    }))
}

/// Deterministically classify an overlay into Tier 0 (affine sensitivity),
/// Tier 1 (exact WASM solve), or Tier 2 (native server with relaxed preview)
/// using compiled matrix structure and the adaptive `20 ms` frame budget.
#[cfg_attr(target_arch = "wasm32", wasm_bindgen::prelude::wasm_bindgen)]
#[must_use]
pub fn optimize_route_policy(
    base_json: &str,
    overlay_json: &str,
    last_solve_ms: Option<f64>,
) -> String {
    encode(BASE.with_borrow_mut(|cache| {
        let overlay = parse(overlay_json)?;
        let overlay =
            OptimizationForkOverlay::from_json(&overlay).map_err(|error| error.to_string())?;
        let base = get_base(cache, base_json)?;
        let structure = base
            .plan
            .structure()
            .with_extra_constraints(&overlay.extra_constraints);
        let route = base
            .plan
            .classify_route(&overlay, last_solve_ms, DEFAULT_FRAME_BUDGET_MS);
        let reply = RoutePolicyReply {
            base_plan_sha256: &base.digest,
            route: route.as_str(),
            within_sensitivity_box: route == OptimizationRoutePolicy::Tier0Sensitivity,
            frame_budget_ms: DEFAULT_FRAME_BUDGET_MS,
            structure: structure.into(),
        };
        serde_json::to_string(&reply).map_err(|error| error.to_string())
    }))
}

/// Compile and cache the Tier-0 linear sensitivity patch for a retained base
/// and return per-constraint `[rhsMin, rhsMax]` stability boxes and slopes.
#[cfg_attr(target_arch = "wasm32", wasm_bindgen::prelude::wasm_bindgen)]
#[must_use]
pub fn optimize_sensitivity_metadata(base_json: &str) -> String {
    encode(BASE.with_borrow_mut(|cache| {
        let base = get_base(cache, base_json)?;
        let structure = base.plan.structure();
        let route =
            OptimizationRoutePolicy::classify_structure(structure, None, DEFAULT_FRAME_BUDGET_MS);
        let patch = base.plan.sensitivity_patch();
        let rows = patch.map_or_else(Vec::new, |compiled| {
            compiled
                .rows()
                .iter()
                .map(RowSensitivityWire::from)
                .collect()
        });
        let reply = SensitivityMetaReply {
            base_plan_sha256: &base.digest,
            route: route.as_str(),
            frame_budget_ms: DEFAULT_FRAME_BUDGET_MS,
            structure: structure.into(),
            has_sensitivity_patch: patch.is_some(),
            rows,
        };
        serde_json::to_string(&reply).map_err(|error| error.to_string())
    }))
}

/// Fast slider-drag path over a retained base digest. Evaluates named RHS
/// overrides directly through the cached Tier-0 sensitivity patch without
/// re-deserializing the base model or re-hashing canonical receipts, falling
/// back to Tier-1 exact WASM solve or Tier-2 escalation if the basis changes.
#[cfg_attr(target_arch = "wasm32", wasm_bindgen::prelude::wasm_bindgen)]
#[must_use]
pub fn optimize_slider_patch(base_digest: &str, rhs_overrides_json: &str) -> String {
    encode(BASE.with_borrow_mut(|cache| {
        let overrides: BTreeMap<String, f64> =
            serde_json::from_str(rhs_overrides_json).map_err(|error| error.to_string())?;
        if overrides.values().any(|value| !value.is_finite()) {
            return Err("RHS overrides must be finite numbers".to_owned());
        }
        let base = get_base(cache, base_digest)?;
        if let Some(eval) = base.plan.evaluate_sensitivity(&overrides) {
            return encode_sensitivity_reply(&base.digest, eval);
        }
        let overlay = OptimizationForkOverlay {
            rhs_overrides: overrides,
            ..OptimizationForkOverlay::default()
        };
        encode_fallback_reply(base, &overlay)
    }))
}

/// Zero-input-JSON fast path for dragging a single indexed constraint slider
/// against an already-retained base digest.
#[cfg_attr(target_arch = "wasm32", wasm_bindgen::prelude::wasm_bindgen)]
#[must_use]
pub fn optimize_slider_delta(base_digest: &str, row_index: usize, new_rhs: f64) -> String {
    encode(BASE.with_borrow_mut(|cache| {
        if !new_rhs.is_finite() {
            return Err("new RHS must be a finite number".to_owned());
        }
        let base = get_base(cache, base_digest)?;
        if let Some(eval) = base
            .plan
            .evaluate_sensitivity_indexed(&[(row_index, new_rhs)])
        {
            return encode_sensitivity_reply(&base.digest, eval);
        }
        let name = base
            .plan
            .constraint_name(row_index)
            .ok_or_else(|| format!("unknown constraint row index `{row_index}`"))?
            .to_owned();
        let overlay = OptimizationForkOverlay {
            rhs_overrides: BTreeMap::from([(name, new_rhs)]),
            ..OptimizationForkOverlay::default()
        };
        encode_fallback_reply(base, &overlay)
    }))
}

fn encode_sensitivity_reply(digest: &str, eval: SensitivityEvaluation) -> Result<String, String> {
    let reply = Tier0Reply {
        base_plan_sha256: digest,
        route: eval.route.as_str(),
        exact: true,
        objective_value: eval.objective_value,
        diff: ForkDiffWire {
            objective_delta: eval.objective_delta,
            changed_variables: wire_changes(eval.changed_variables),
            newly_binding_constraints: eval.newly_binding_constraints,
        },
    };
    serde_json::to_string(&reply).map_err(|error| error.to_string())
}

fn encode_fallback_reply(
    base: &PreviewBase,
    overlay: &OptimizationForkOverlay,
) -> Result<String, String> {
    let route = OptimizationRoutePolicy::classify_structure(
        base.plan.structure(),
        None,
        DEFAULT_FRAME_BUDGET_MS,
    );
    if route == OptimizationRoutePolicy::Tier2ServerWithRelaxedPreview {
        let reply = EscalatedReply {
            base_plan_sha256: &base.digest,
            route: route.as_str(),
            requires_server: true,
        };
        return serde_json::to_string(&reply).map_err(|error| error.to_string());
    }
    let result: OptimizationForkResult =
        base.plan.fork(overlay).map_err(|error| error.to_string())?;
    let diff = result.diff.map(|diff| ForkDiffWire {
        objective_delta: diff.objective_delta,
        changed_variables: wire_changes(diff.changed_variables),
        newly_binding_constraints: diff.newly_binding_constraints,
    });
    let reply = Tier1Reply {
        base_plan_sha256: &base.digest,
        route: route.as_str(),
        exact: true,
        objective_value: result.receipt.objective_value,
        diff,
        receipt_sha256: result.receipt.receipt_sha256,
    };
    serde_json::to_string(&reply).map_err(|error| error.to_string())
}

fn wire_changes(changes: BTreeMap<String, VariableChange>) -> BTreeMap<String, VariableChangeWire> {
    changes
        .into_iter()
        .map(|(name, change)| {
            (
                name,
                VariableChangeWire {
                    before: change.before,
                    after: change.after,
                },
            )
        })
        .collect()
}

fn get_base<'a>(
    cache: &'a mut Option<PreviewBase>,
    input: &str,
) -> Result<&'a PreviewBase, String> {
    let found = cache
        .as_ref()
        .is_some_and(|base| base.digest == input || base.input == input);
    if !found {
        let json = parse(input)?;
        let request = BasePlanRequest::from_json(&json).map_err(|error| error.to_string())?;
        let digest = BasePlanRequest::digest_of(&json).map_err(|error| error.to_string())?;
        let plan = request.solve().map_err(|error| error.to_string())?;
        *cache = Some(PreviewBase {
            input: input.to_owned(),
            digest,
            plan,
        });
    }
    cache
        .as_ref()
        .ok_or_else(|| "base plan is unavailable".to_owned())
}

fn parse(input: &str) -> Result<JsonValue, String> {
    serde_json::from_str(input).map_err(|error| error.to_string())
}

fn encode(result: Result<String, String>) -> String {
    result.unwrap_or_else(|error| serde_json::json!({"error": error}).to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn optimize_preview_fork_and_tier0_slider_patch_preserve_parity() {
        use norn_testkit::hegel::{Hegel, generators as gs};
        let pv = |raw: &str| serde_json::from_str::<serde_json::Value>(raw).expect("json");
        Hegel::new(|tc| {
            let int = |lo, hi| tc.draw(gs::integers::<u32>().min_value(lo).max_value(hi));
            let (upper, rhs, gain, capacity) = (int(1, 20), int(1, 20), int(1, 9), int(1, 30));
            let input = format!(
                r#"{{"variables":[{{"name":"units","upper":{upper}}}],"constraints":[{{"name":"capacity","sense":"le","rhs":{rhs},"terms":{{"units":1}}}}],"objective":{{"sense":"max","terms":{{"units":{gain}}}}}}}"#
            );
            let json = pv(&optimize_preview(&input));
            let d = json["basePlanSha256"].as_str().expect("digest");
            let request = BasePlanRequest::from_json(&serde_json::from_str(&input).expect("input"));
            let base = request.expect("request").solve().expect("base plan");
            let overlay = serde_json::json!({"rhsOverrides": {"capacity": capacity}}).to_string();
            let fork = optimize_fork_preview(d, &overlay);
            let delta = OptimizationForkOverlay::from_json(&parse(&overlay).expect("overlay"));
            let solved = base.fork(&delta.expect("overlay")).expect("fork");
            assert_eq!(fork, session_json(d, &solved.receipt, Some(&solved)).expect("session"));
            assert_eq!(fork, optimize_fork_preview(&input, &overlay));
            let preview = pv(&optimize_slider_delta(d, 0, f64::from(capacity)));
            let objective = preview["objectiveValue"].as_f64();
            assert_eq!(objective, solved.receipt.objective_value);
            let reference = f64::from(gain.saturating_mul(upper.min(capacity)));
            assert!(objective.is_some_and(|value| (value - reference).abs() < 1e-9));
            let patch = serde_json::json!({"capacity": capacity}).to_string();
            assert_eq!(preview, pv(&optimize_slider_patch(d, &patch)));
        })
        .run();
    }
}
