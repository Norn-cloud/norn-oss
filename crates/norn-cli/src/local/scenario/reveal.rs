#![doc = " Declarative `reveal` scenario step routed through `LocalCell::reveal_object_property`."]

use norn_api::local_cell::{LocalActor, LocalCell};
use norn_api::privacy::NornRevealRequest;
use norn_ir::RuntimeValue;

use super::{Scenario, StepScope, step_scope_query};
use crate::local::format_refusal;
use crate::local::scenario_assert::{StepExpect, values_match};

#[doc = " Expected outcome of a declarative `\"op\": \"reveal\"` step."]
#[derive(Debug, Default)]
pub(crate) struct RevealExpect {
    pub(crate) status: Option<u16>,
    pub(crate) value: Option<RuntimeValue>,
    pub(crate) markings: Option<Vec<String>>,
    pub(crate) step: StepExpect,
}

#[doc = " Payload for a declarative `\"op\": \"reveal\"` scenario step."]
#[derive(Debug)]
pub(crate) struct RevealStep {
    pub(crate) object_type: String,
    pub(crate) id: String,
    pub(crate) property: String,
    pub(crate) purpose: Option<String>,
    pub(crate) idempotency_key: Option<String>,
    pub(crate) actor: Option<LocalActor>,
    pub(crate) scope: StepScope,
    pub(crate) expect: RevealExpect,
}

#[doc = " Execute one `\"op\": \"reveal\"` step through `LocalCell::reveal_object_property`."]
pub(super) fn run_reveal_step(
    cell: &LocalCell,
    scenario: &Scenario,
    step: &RevealStep,
    step_idx: usize,
) -> Result<(), String> {
    let sq = step_scope_query(scenario, &step.scope);
    let request = NornRevealRequest {
        property: step.property.clone(),
        purpose: step.purpose.clone(),
        idempotency_key: step
            .idempotency_key
            .clone()
            .unwrap_or_else(|| format!("__norn_reveal:{step_idx}")),
    };
    let outcome = cell.reveal(
        &sq,
        step.actor.as_ref(),
        &step.object_type,
        &step.id,
        &request,
    );
    let want_ok = step.expect.status.map_or_else(
        || {
            step.expect.step.status.ok.unwrap_or_else(|| {
                step.expect.step.status.refusal_code.is_none()
                    && step.expect.step.status.diagnostic_code.is_none()
            })
        },
        |status| status == 200,
    );
    match outcome {
        Ok(revealed) => {
            if !want_ok {
                return Err(format!(
                    "expected reveal refusal (status {:?}), but reveal succeeded",
                    step.expect.status
                ));
            }
            if let Some(expected_value) = &step.expect.value
                && !values_match(&revealed.value, expected_value)
            {
                return Err(format!(
                    "reveal value mismatch: expected {expected_value:?}, got {:?}",
                    revealed.value
                ));
            }
            if let Some(expected_markings) = &step.expect.markings {
                let mut want = expected_markings.clone();
                let mut got = revealed.receipt.markings;
                want.sort();
                got.sort();
                if got != want {
                    return Err(format!(
                        "reveal markings mismatch: expected {want:?}, got {got:?}"
                    ));
                }
            }
            Ok(())
        }
        Err(refusal) => {
            if want_ok {
                return Err(format!(
                    "expected reveal status 200, got {}",
                    format_refusal(&refusal)
                ));
            }
            if let Some(want_status) = step.expect.status
                && refusal.status != want_status
            {
                return Err(format!(
                    "expected reveal status {want_status}, got {} ({}: {})",
                    refusal.status, refusal.code, refusal.message
                ));
            }
            if let Some(expected_code) = &step.expect.step.status.refusal_code
                && refusal.code != *expected_code
            {
                return Err(format!(
                    "expected refusalCode `{expected_code}`, got `{}` ({})",
                    refusal.code, refusal.message
                ));
            }
            if let Some(expected_diag) = &step.expect.step.status.diagnostic_code
                && !refusal
                    .diagnostics
                    .iter()
                    .any(|diag| diag.code == *expected_diag)
            {
                return Err(format!("expected diagnosticCode `{expected_diag}`"));
            }
            Ok(())
        }
    }
}
