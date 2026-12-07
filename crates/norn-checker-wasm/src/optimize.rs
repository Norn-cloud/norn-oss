//! Browser optimization previews backed by a retained numeric base plan.

use std::cell::RefCell;
use std::sync::Arc;

use norn_ir::JsonValue;
use norn_projections::optimization::solver::fork::{
    BasePlanRequest, MAX_FORK_CONSTRAINTS, OptimizationForkOverlay, SolvedBasePlan, session_json,
};

struct PreviewBase {
    input: String,
    digest: String,
    plan: Arc<SolvedBasePlan>,
}

thread_local! {
    static BASE: RefCell<Option<PreviewBase>> = const { RefCell::new(None) };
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

fn get_base<'a>(
    cache: &'a mut Option<PreviewBase>,
    input: &str,
) -> Result<&'a PreviewBase, String> {
    let found = cache
        .as_ref()
        .is_some_and(|base| base.input == input || base.digest == input);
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

    #[test]
    #[allow(
        clippy::print_stdout,
        reason = "receipt digests can be compared with the same fixture in the WASM runtime"
    )]
    fn optimize_preview_reuses_the_base_and_emits_the_shared_canonical_receipt()
    -> Result<(), Box<dyn std::error::Error>> {
        let input = r#"{"variables":[{"name":"units","upper":10}],"constraints":[{"name":"capacity","sense":"le","rhs":8,"terms":{"units":1}}],"objective":{"sense":"max","terms":{"units":2}}}"#;
        let preview = optimize_preview(input);
        let json: serde_json::Value = serde_json::from_str(&preview)?;
        let digest = json
            .get("basePlanSha256")
            .and_then(serde_json::Value::as_str)
            .ok_or("missing base digest")?;
        let overlay = r#"{"rhsOverrides":{"capacity":4}}"#;
        let fork = optimize_fork_preview(digest, overlay);
        assert_eq!(fork, optimize_fork_preview(input, overlay));
        let request = BasePlanRequest::from_json(&serde_json::from_str(input)?)?;
        let result =
            request
                .solve()?
                .fork(&OptimizationForkOverlay::from_json(&serde_json::from_str(
                    overlay,
                )?)?)?;
        assert_eq!(fork, session_json(digest, &result.receipt, Some(&result))?);
        let base_receipt = json
            .pointer("/receipt/receiptSha256")
            .and_then(serde_json::Value::as_str)
            .ok_or("missing base receipt digest")?;
        println!(
            "native optimization parity: base={base_receipt}, fork={}",
            result.receipt.receipt_sha256
        );
        assert_eq!(result.receipt.objective_value, Some(8.0));
        assert_eq!(result.diff.map(|diff| diff.objective_delta), Some(-8.0));
        assert!(optimize_fork_preview(digest, r#"{"unknown":true}"#).contains("\"error\""));
        Ok(())
    }
}
