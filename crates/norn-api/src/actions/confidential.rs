use http::StatusCode;
use norn_cell::store::MarkingReveal;
use norn_cell::{
    CellError, HostReader, HostStore, MAIN_WORLD, compute::lineage::keyed_receipt_handle,
    engine::SqlEngine,
};
use norn_checker::ifc::v2::lattice::LabelCatalog;
use norn_ir::v2::label::{ConfidentialOutcome, ConfidentialOutcomeParse, IntegrityLevel};
use norn_ir::{ActionRoot, JsonValue, MarkingId, RuntimeValue};
use norn_kernel::action_commit::v2_exec::{V2_EXTENSION, V2Policy, source_markings};
use norn_kernel::{
    ACTION_CALL_TYPE, ActionCall, ActionOutcome, ActionRefusal, CONFIDENTIAL_REFUSED_EFFECT,
    TypeCatalog,
};

use super::{ActionCallOutcome, ActionCommit, ActionReceipt};
use crate::host::{ActionCell, DevHost};
use crate::refusal::Refusal;
use serde::Deserialize;

const OUTCOME_PROPERTY: &str = "transition";

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub enum OutcomeChoice {
    Closed,
    Open(String),
}

#[must_use]
pub fn should_redact_outcome<E: SqlEngine>(
    host: &DevHost<E>,
    policy: &V2Policy,
    action: &ActionRoot,
    actor: &str,
) -> bool {
    match confidential_outcome(action) {
        ConfidentialOutcomeParse::Absent => false,
        ConfidentialOutcomeParse::Invalid(_) => true,
        ConfidentialOutcomeParse::Valid(outcome) => {
            !clears(host, policy, outcome.markings(), actor)
        }
    }
}

fn clears<E: SqlEngine>(
    host: &DevHost<E>,
    policy: &V2Policy,
    markings: &[MarkingId],
    actor: &str,
) -> bool {
    let catalog = LabelCatalog::new(&policy.markings);
    let Ok(wanted) = catalog.reading_label(markings) else {
        return false;
    };
    let revealed: Vec<MarkingId> = policy
        .markings
        .iter()
        .filter(|marking| host.reveals(actor, marking.id.as_str()))
        .map(|marking| marking.id.clone())
        .collect();
    !matches!(wanted.integrity, IntegrityLevel::Untrusted)
        && catalog
            .reading_label(&revealed)
            .is_ok_and(|held| catalog.flows_to(&wanted, &held))
}

fn withheld() -> Refusal {
    Refusal::new(
        StatusCode::FORBIDDEN,
        "action.outcome_withheld",
        "the caller may not open this result",
        "send the action with outcome \"closed\", or ask someone who may open it",
    )
}

pub(super) fn opened<E: SqlEngine>(
    host: &DevHost<E>,
    policy: &V2Policy,
    action: &ActionRoot,
    actor: &str,
    choice: Option<OutcomeChoice>,
) -> Result<Option<String>, Refusal> {
    let held = match confidential_outcome(action) {
        ConfidentialOutcomeParse::Absent => {
            return if choice.is_none() {
                Ok(None)
            } else {
                Err(Refusal::invalid(
                    "outcome is sent only for an action with a confidential outcome",
                ))
            };
        }
        ConfidentialOutcomeParse::Invalid(_) => false,
        ConfidentialOutcomeParse::Valid(outcome) => clears(host, policy, outcome.markings(), actor),
    };
    match (choice, held) {
        (Some(OutcomeChoice::Closed), _) | (None, false) => Ok(None),
        (Some(OutcomeChoice::Open(purpose)), held) => {
            crate::privacy::check_purpose(&purpose)?;
            if held {
                Ok(Some(purpose))
            } else {
                Err(withheld())
            }
        }
        (None, true) => Err(Refusal::new(
            StatusCode::BAD_REQUEST,
            "action.outcome_choice_required",
            "say whether to open the result of this action",
            "send outcome {\"open\": \"<reason>\"} to see the result, or \"closed\"; nothing was saved",
        )),
    }
}

pub(super) fn record_opening<E: SqlEngine>(
    host: &DevHost<E>,
    cell: &mut ActionCell<E>,
    (catalog, policy): (&TypeCatalog<'_>, &V2Policy),
    call: &ActionCall<'_>,
    purpose: &str,
) -> Result<(), Refusal> {
    let key = format!("{}/{}", call.action.action_id, call.idempotency_key);
    let read = cell.owner().read();
    let version = read
        .version(MAIN_WORLD, ACTION_CALL_TYPE, &key)
        .map_err(|_error| unopened())?;
    if version == 0 {
        return Err(unopened());
    }
    let mut markings = read
        .fact_occurrence_markings(MAIN_WORLD, ACTION_CALL_TYPE, &key, Some(version))
        .map_err(|_error| unopened())?
        .ok_or_else(unopened)?;
    let declared = match confidential_outcome(call.action) {
        ConfidentialOutcomeParse::Valid(outcome) => outcome.markings().to_vec(),
        ConfidentialOutcomeParse::Absent => Vec::new(),
        ConfidentialOutcomeParse::Invalid(_) => return Err(unopened()),
    };
    if !declared
        .iter()
        .all(|marking| markings.contains(marking.as_str()))
    {
        return Err(unopened());
    }
    let sources = read
        .receipt_for_fact_version(MAIN_WORLD, ACTION_CALL_TYPE, &key, version)
        .and_then(|receipt| read.result_sources(receipt.body.commit_seq))
        .map_err(|_error| unopened())?
        .ok_or_else(unopened)?;
    markings
        .extend(source_markings(&*cell, catalog, policy, &sources).map_err(|_error| unopened())?);
    let ids: Vec<MarkingId> = markings.iter().cloned().map(MarkingId).collect();
    if !clears(host, policy, &ids, &call.actor) {
        return Err(unopened());
    }
    let opening = MarkingReveal {
        object_type: ACTION_CALL_TYPE.to_owned(),
        key,
        property: OUTCOME_PROPERTY.to_owned(),
        version,
        markings: markings.into_iter().collect(),
        actor: call.actor.clone(),
        purpose: purpose.to_owned(),
        revealed_at: None,
    };
    cell.record_repeated_reveal(&opening)
        .map_err(|_error| unopened())
        .and_then(|outcome| crate::privacy::recorded(outcome).map_err(|_refusal| unopened()))
        .map(|_receipt| ())
}

pub(crate) fn keeps_markings<E: SqlEngine>(
    reader: &HostReader<'_, E>,
    key: &str,
    version: u64,
) -> Result<bool, CellError> {
    let markings =
        reader.fact_occurrence_markings(MAIN_WORLD, ACTION_CALL_TYPE, key, Some(version))?;
    Ok(markings.is_none_or(|markings| !markings.is_empty()))
}

pub(super) fn stays_closed<E: SqlEngine>(
    store: &HostStore<E>,
    action_id: &str,
    idempotency_key: &str,
) -> Result<bool, CellError> {
    let key = format!("{action_id}/{idempotency_key}");
    let reader = store.read();
    reader
        .version(MAIN_WORLD, ACTION_CALL_TYPE, &key)
        .and_then(|version| keeps_markings(&reader, &key, version))
}

pub(super) fn told_refused(outcome: Option<&ActionOutcome>) -> bool {
    matches!(outcome, Some(ActionOutcome::Replayed { record })
        if record.effect_kind() == Some(CONFIDENTIAL_REFUSED_EFFECT))
}

pub(super) fn unopened() -> Refusal {
    let mut refusal = Refusal::new(
        StatusCode::SERVICE_UNAVAILABLE,
        "action.outcome_unopened",
        "the action was processed, but its result can't be opened now",
        "send the same action and idempotency key again, with outcome \"closed\" if you don't need the result",
    );
    refusal.retryable = true;
    refusal
}

pub(super) fn unconfirmed(error: &ActionRefusal<CellError>) -> Option<Refusal> {
    if !matches!(
        error,
        ActionRefusal::Decision(_) | ActionRefusal::StalePreconditionRead { .. }
    ) {
        return None;
    }
    let refusal = save_unconfirmed(
        "It isn't confirmed whether the action was saved. Send it again with the same idempotency key.",
        "send the same action and idempotency key again",
    );
    Some(refusal.with_cause(format!("{error:?}")))
}

pub(super) fn save_unconfirmed(message: &str, next: &str) -> Refusal {
    let mut refusal = Refusal::new(
        StatusCode::SERVICE_UNAVAILABLE,
        "action.save_unconfirmed",
        message,
        next,
    );
    refusal.retryable = true;
    refusal
}

#[must_use]
pub fn opaque_receipt(
    action_id: &str,
    idempotency_key: &str,
    outcome: &ActionOutcome,
    key: &[u8],
) -> ActionReceipt {
    let record = match outcome {
        ActionOutcome::Committed { record, .. } | ActionOutcome::Replayed { record } => record,
    };
    let material = format!("confidential:{action_id}/{idempotency_key}");
    ActionReceipt {
        outcome: ActionCallOutcome::Accepted,
        action_id: action_id.to_owned(),
        idempotency_key: idempotency_key.to_owned(),
        object_type: record.object.object_type.as_str().to_owned(),
        object_id: record.object.key.clone(),
        version: 0,
        receipt: ActionCommit {
            commit_seq: 0,
            receipt_hash: keyed_receipt_handle(key, &material),
            definitions_version: 0,
            model_hash: String::new(),
        },
        output: RuntimeValue::Null,
    }
}

pub(super) fn confidential_outcome(action: &ActionRoot) -> ConfidentialOutcomeParse {
    if action.effect_program.is_some() || action.synchronous_rule.is_some() {
        return ConfidentialOutcomeParse::Absent;
    }
    let Some(JsonValue::Object(ext)) = action.extensions.as_ref().and_then(|e| e.get(V2_EXTENSION))
    else {
        return ConfidentialOutcomeParse::Absent;
    };
    let Some(JsonValue::Object(decl)) = ext.get("action") else {
        return ConfidentialOutcomeParse::Absent;
    };
    ConfidentialOutcome::parse_json_value(decl.get("confidentialOutcome"))
}

pub(super) fn has_confidential_outcome(action: &ActionRoot) -> bool {
    !matches!(
        confidential_outcome(action),
        ConfidentialOutcomeParse::Absent
    )
}
