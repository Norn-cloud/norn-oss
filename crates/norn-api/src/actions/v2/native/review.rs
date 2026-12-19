use http::StatusCode;
use norn_cell::compute::lineage::{keyed_lineage_handle, keyed_receipt_handle};
use norn_cell::{MAIN_WORLD, engine::SqlEngine};
use norn_ir::provenance::FactRef;
use norn_kernel::action_commit::v2_exec::review::{Finding, accept_stored, propose_stored};
use serde::{Deserialize, Serialize};
use serde_json::json;

use crate::actions::MAX_ACTION_BODY_BYTES;
use crate::authz::{
    AccessRequest, KernelAuthorizer, Operation, ReadCapability, RefusalDetailRequest,
};
use crate::host::{ActionCell, DevHost};
use crate::object_routes::{
    ObjectAccess, not_found, permitted, question_sources_permitted, row_and_sources_readable,
    rows_with_sources, snapshot_moved, version_of,
};
use crate::refusal::Refusal;

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Request {
    definitions_version: u64,
    evidence: FactRef,
    acceptance: Option<String>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct Reviewed {
    ok: bool,
    definitions_version: u64,
    evidence: FactRef,
    proposal: norn_kernel::action_commit::v2_exec::review::Proposal,
}

pub(in crate::actions::v2) fn http<E: SqlEngine>(
    host: &DevHost<E>,
    actor: Option<&str>,
    access: &dyn ObjectAccess,
    action: &str,
    body: &str,
    now: u64,
    accept: bool,
) -> (StatusCode, String) {
    match review(host, actor, access, action, body, now, accept) {
        Ok(value) => (StatusCode::OK, value),
        Err(error) => super::wire::denied(
            StatusCode::from_u16(error.status).unwrap_or(StatusCode::INTERNAL_SERVER_ERROR),
            &error,
        ),
    }
}

fn readable<E: SqlEngine>(
    host: &DevHost<E>,
    cell: &ActionCell<E>,
    access: &dyn ObjectAccess,
    actor: &str,
    fact: &FactRef,
    evidence: bool,
) -> Result<(), Refusal> {
    let reader = cell.owner().read();
    let row = reader
        .object(MAIN_WORLD, fact.object_type.as_str(), &fact.key)
        .map_err(|_error| not_found())?
        .ok_or_else(not_found)?;
    let (row, sources) = rows_with_sources(&reader, Ok(vec![row]))
        .map_err(|_error| not_found())?
        .pop()
        .ok_or_else(not_found)?;
    if !row_and_sources_readable(host, access, actor, &row, &sources)
        || !permitted(host, access, actor, &row, ReadCapability::Sources)
        || !question_sources_permitted(host, access, actor, &sources, ReadCapability::Sources)
        || !evidence
            && reader
                .observation_is_quarantined(MAIN_WORLD, &row)
                .unwrap_or(true)
    {
        return Err(not_found());
    }
    Ok(())
}

fn review<E: SqlEngine>(
    host: &DevHost<E>,
    actor: Option<&str>,
    access: &dyn ObjectAccess,
    action_id: &str,
    body: &str,
    now: u64,
    accept: bool,
) -> Result<String, Refusal> {
    let subject = super::verified_subject(host, actor)?;
    if body.len() > MAX_ACTION_BODY_BYTES {
        return Err(Refusal::invalid("review request too large"));
    }
    let request: Request = serde_json::from_str(body).map_err(|_error| {
        Refusal::invalid("expected definitionsVersion and a versioned evidence reference")
    })?;
    if accept != request.acceptance.is_some()
        || request
            .acceptance
            .as_ref()
            .is_some_and(|s| s.trim().is_empty())
    {
        return Err(Refusal::invalid(
            "acceptance is required only on accept-review",
        ));
    }
    let _epoch = host.definition_read()?;
    let mut mount = host.hosted_v2.lock().map_err(Refusal::host)?;
    if mount.pinned.is_some() {
        return Err(not_found());
    }
    let mut cell = host.cell()?;
    let snapshot = version_of(&cell.owner().read())?;
    if access.read_version().is_some_and(|pin| pin != snapshot) {
        return Err(snapshot_moved());
    }
    access.within_snapshot();
    let retained = super::installed(&mut mount, &cell, Some(request.definitions_version))?;
    let key = mount.receipt_handle_key().map_err(Refusal::host)?;
    let acceptance_key = zeroize::Zeroizing::new(super::super::handle_key(
        &mount.key().map_err(Refusal::host)?,
    ));
    drop(mount);
    retained.check_authority(host)?;
    host.authorizer.authorize(&AccessRequest {
        scope: host.scope(),
        actor: Some(&subject),
        operation: Operation::CallAction(action_id.to_owned()),
    })?;
    let (artifact, action) = retained.actions.get(action_id).ok_or_else(not_found)?;
    readable(host, &cell, access, &subject, &request.evidence, true)?;
    let msg = super::request(action_id, r#"{"ids":{}}"#, true)?;
    let mut call = super::build_call(host, artifact, action, msg, subject, now);
    call.input.clear();
    let model = cell.owner().model().clone();
    let catalog = model
        .type_catalog()
        .with_governing_laws(model.law_artifacts());
    let authority = KernelAuthorizer(
        host.authorizer.as_ref(),
        host.scope(),
        Some(&retained.policy),
    );
    let result = cell
        .with_definitions_version(retained.version, |cell| {
            propose_stored(cell, &catalog, &call, &authority, &request.evidence)
        })
        .map_err(Refusal::host)?;
    if let Ok(proposal) = &result {
        for fact in proposal.facts.values() {
            readable(host, &cell, access, &call.actor, fact, false)?;
        }
    }
    if version_of(&cell.owner().read())? != snapshot {
        return Err(snapshot_moved());
    }
    retained.check_authority(host)?;
    let detail = host
        .authorizer
        .disclose_refusal_detail(&RefusalDetailRequest {
            scope: host.scope(),
            actor: &call.actor,
            action_id,
        });
    let proposal = match result {
        Err(Finding::Unavailable | Finding::InvalidMapping) => return Err(not_found()),
        Err(finding) => return Ok(json!({"ok":false, "finding":finding}).to_string()),
        Ok(proposal) => proposal,
    };
    let mut proposal = proposal;
    let digest = proposal.acceptance.take();
    let handle = |value: &str| {
        keyed_lineage_handle(
            acceptance_key.as_slice(),
            &format!(
                "norn.review/1:{}:{}:{value}",
                retained.version, retained.receipt_sha256
            ),
        )
    };
    proposal.acceptance = digest.as_deref().map(handle);
    if let Some(expected) = request.acceptance {
        let accepted = |hash: &str| {
            let receipt = format!("sha256:{}", keyed_receipt_handle(key.as_slice(), hash));
            json!({"ok":true,"receiptHash":receipt}).to_string()
        };
        let rejected = |finding: Finding| json!({"ok":false,"finding":finding}).to_string();
        if proposal.finding == Some(Finding::Replay) {
            if let Some((idempotency_key, original)) = proposal.replay_binding()
                && handle(original) == expected
            {
                let stored =
                    super::super::original_receipt(cell.owner(), action_id, idempotency_key)
                        .map_err(|_error| super::receipt_unavailable())?;
                return Ok(accepted(&stored.hash));
            }
            return Ok(rejected(Finding::Replay));
        }
        if proposal.acceptance.as_deref() != Some(expected.as_str()) {
            return Ok(rejected(Finding::StaleEvidence));
        }
        let digest = digest.ok_or_else(not_found)?;
        cell.advance_to(call.turn.now);
        let outcome = cell
            .with_definitions_version(retained.version, |cell| {
                accept_stored(
                    cell,
                    &catalog,
                    &call,
                    &authority,
                    &request.evidence,
                    &digest,
                )
            })
            .map_err(Refusal::host)?;
        return match outcome {
            Ok(norn_kernel::ActionOutcome::Committed { receipt, .. }) => {
                let stored = cell
                    .owner()
                    .read()
                    .receipt_at(receipt.seq.0)
                    .map_err(|_error| super::receipt_unavailable())?
                    .ok_or_else(super::receipt_unavailable)?;
                Ok(accepted(&stored.hash))
            }
            Ok(norn_kernel::ActionOutcome::Replayed { .. }) | Err(Finding::Replay) => {
                Ok(rejected(Finding::Replay))
            }
            Err(Finding::Unavailable | Finding::InvalidMapping) => Err(not_found()),
            Err(_) => Ok(rejected(Finding::StaleEvidence)),
        };
    }
    if !detail && let Some(Finding::Contradiction { code }) = &mut proposal.finding {
        *code = "action.precondition".into();
    }
    serde_json::to_string(&Reviewed {
        ok: true,
        definitions_version: retained.version,
        evidence: request.evidence,
        proposal,
    })
    .map_err(Refusal::host)
}
