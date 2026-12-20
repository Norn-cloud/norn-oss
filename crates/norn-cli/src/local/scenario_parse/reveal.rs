use norn_ir::RuntimeObject;

use super::{
    ScenarioStep, opt_string, opt_string_vec, opt_u64, parse_expect, parse_opt_actor,
    parse_step_scope, reject_unknown_keys, req_string,
};
use crate::local::scenario::{RevealExpect, RevealStep};

pub(super) fn parse_reveal_step(obj: &RuntimeObject, ctx: &str) -> Result<ScenarioStep, String> {
    reject_unknown_keys(
        obj,
        &[
            "op",
            "type",
            "id",
            "property",
            "purpose",
            "idempotencyKey",
            "expectedVersion",
            "actor",
            "org",
            "env",
            "expectStatus",
            "expectValue",
            "expectMarkings",
            "expect",
        ],
        ctx,
    )?;
    let status = match opt_u64(obj, "expectStatus", ctx)? {
        None => None,
        Some(code) => {
            let Ok(status) = u16::try_from(code) else {
                return Err(format!(
                    "{ctx}: `expectStatus` must be an HTTP status code (100..=599)"
                ));
            };
            if !(100..=599).contains(&status) {
                return Err(format!(
                    "{ctx}: `expectStatus` must be an HTTP status code (100..=599)"
                ));
            }
            Some(status)
        }
    };
    Ok(ScenarioStep::Reveal(Box::new(RevealStep {
        object_type: req_string(obj, "type", ctx)?,
        id: req_string(obj, "id", ctx)?,
        property: req_string(obj, "property", ctx)?,
        purpose: opt_string(obj, "purpose", ctx)?,
        idempotency_key: opt_string(obj, "idempotencyKey", ctx)?,
        expected_version: opt_u64(obj, "expectedVersion", ctx)?
            .map(|v| {
                std::num::NonZeroU64::new(v)
                    .ok_or_else(|| format!("{ctx}: expectedVersion must be positive"))
            })
            .transpose()?,
        actor: parse_opt_actor(obj, ctx)?,
        scope: parse_step_scope(obj, ctx)?,
        expect: RevealExpect {
            status,
            value: obj.get("expectValue").cloned(),
            markings: opt_string_vec(obj, "expectMarkings", ctx)?,
            step: parse_expect(obj, &["ok", "refusalCode", "diagnosticCode"], ctx)?,
        },
    })))
}
