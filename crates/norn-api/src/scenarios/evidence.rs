//! Scenario proposal boundary checks over [`norn_cell::fork_evidence`],
//! [`norn_cell::fork_merge`], and [`norn_cell::fork_scenario`].

use norn_cell::engine::SqlEngine;
use norn_cell::fork_evidence::verify_main_receipt;
use norn_cell::fork_merge::ForkMergeRefusalReason;
use norn_cell::fork_scenario::fixture_key;

use crate::host::DevHost;
use crate::refusal::Refusal;

/// Verify that the live cell's latest committed receipt (if any) carries zero
/// fork provenance (`FORK-EVIDENCE-1`) and that the proposed scenario id is not
/// the main world before re-issuing scenario calls on live.
pub(super) fn verify_proposal_boundary<E: SqlEngine>(
    host: &DevHost<E>,
    scenario_id: &str,
) -> Result<(), Refusal> {
    if scenario_id == norn_cell::MAIN_WORLD {
        return Err(Refusal::invalid(
            ForkMergeRefusalReason::NotDecisionFork {
                detail: "scenario id cannot be main".to_owned(),
            }
            .to_string(),
        ));
    }
    let _proposal_fixture_tag = fixture_key(scenario_id, 0);
    let guard = host.cell()?;
    let store = guard.owner();
    let head = store.verified_head().map_err(Refusal::host)?;
    if head.commits > 0
        && let Some(receipt) = store
            .read()
            .receipt_at(head.commits)
            .map_err(Refusal::host)?
    {
        verify_main_receipt(&receipt).map_err(Refusal::host)?;
    }
    Ok(())
}
