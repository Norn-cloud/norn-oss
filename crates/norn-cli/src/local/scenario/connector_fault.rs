//! Declarative `connector_fault` scenario step exercising real outbox chaos reconciliation.

use norn_api::local_cell::{ConnectorFaultSpec, ScenarioCell};

use crate::local::format_refusal;

/// Expected outcome of a declarative `"op": "connector_fault"` step.
#[derive(Debug)]
pub(crate) struct ConnectorFaultExpect {
    pub(crate) ok: bool,
    pub(crate) refusal_code: Option<String>,
    pub(crate) remote_effects: u64,
    pub(crate) local_settlements: u64,
}

impl Default for ConnectorFaultExpect {
    fn default() -> Self {
        Self {
            ok: true,
            refusal_code: None,
            remote_effects: 1,
            local_settlements: 1,
        }
    }
}

/// Payload for a declarative `"op": "connector_fault"` scenario step.
#[derive(Debug)]
pub(crate) struct ConnectorFaultStep {
    pub(crate) spec: ConnectorFaultSpec,
    pub(crate) expect: ConnectorFaultExpect,
}

/// Execute one `"op": "connector_fault"` step over `cell`'s real outbox ledger.
pub(super) fn run_connector_fault_step(
    cell: &ScenarioCell,
    step: &ConnectorFaultStep,
) -> Result<(), String> {
    match cell.run_connector_fault(&step.spec) {
        Ok(report) => {
            if !step.expect.ok {
                return Err(format!(
                    "expected connector_fault refusal, but fault `{}` succeeded",
                    report.fault
                ));
            }
            if !report.fault_observed {
                return Err(format!(
                    "connector fault `{}` did not observe expected chaos transition",
                    report.fault
                ));
            }
            if report.remote_effects != step.expect.remote_effects {
                return Err(format!(
                    "expected remoteEffects={}, got {}",
                    step.expect.remote_effects, report.remote_effects
                ));
            }
            if report.local_settlements != step.expect.local_settlements {
                return Err(format!(
                    "expected localSettlements={}, got {}",
                    step.expect.local_settlements, report.local_settlements
                ));
            }
            if report.pending_after != 0 {
                return Err(format!(
                    "expected 0 pending outbox commands after reconciliation, got {}",
                    report.pending_after
                ));
            }
            Ok(())
        }
        Err(refusal) => {
            if step.expect.ok {
                return Err(format!(
                    "expected connector_fault ok, got {}",
                    format_refusal(&refusal)
                ));
            }
            if let Some(expected_code) = &step.expect.refusal_code
                && refusal.code != *expected_code
            {
                return Err(format!(
                    "expected refusalCode `{expected_code}`, got `{}` ({})",
                    refusal.code, refusal.message
                ));
            }
            Ok(())
        }
    }
}
