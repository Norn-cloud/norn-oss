#![doc = " Constant-shape opaque response projection for confidential-outcome v2 actions."]
#![doc = ""]
#![doc = " When a typed v2 action declares `confidentialOutcome` markings `L_out` and the"]
#![doc = " caller does not hold `norn.reveal` clearance covering `L_out`, the API returns a"]
#![doc = " uniform [`ActionReceipt`] (`outcome: \"accepted\"`, `version: 0`, `commitSeq: 0`,"]
#![doc = " `recordedAtMs: 0`, and a keyed handle derived solely from `(action_id, idempotency_key)`)."]
#![doc = " Committed calls, refused calls, and idempotent retries therefore produce byte-for-byte"]
#![doc = " identical responses for uncleared callers, while cleared callers receive full receipts"]
#![doc = " and typed refusals."]

use norn_cell::{compute::lineage::keyed_receipt_handle, engine::SqlEngine};
use norn_checker::ifc::v2::lattice::LabelCatalog;
use norn_ir::v2::label::IntegrityLevel;
use norn_ir::{ActionRoot, JsonValue, MarkingId, RuntimeValue};
use norn_kernel::ActionOutcome;
use norn_kernel::action_commit::v2_exec::{V2_EXTENSION, V2Policy};

use super::{ActionCallOutcome, ActionCommit, ActionReceipt};
use crate::host::DevHost;

#[doc = " Whether `action` declares `confidentialOutcome` markings that `actor` lacks"]
#[doc = " `norn.reveal` clearance to observe. Fails closed (`true`) if the declaration"]
#[doc = " is malformed or references an undeclared/untrusted marking."]
#[must_use]
pub fn should_redact_outcome<E: SqlEngine>(
    host: &DevHost<E>,
    policy: &V2Policy,
    action: &ActionRoot,
    actor: &str,
) -> bool {
    let Some(markings) = confidential_outcome_markings(action) else {
        return false;
    };
    let catalog = LabelCatalog::new(&policy.markings);
    let Ok(outcome_label) = catalog.label(&markings) else {
        return true;
    };
    if matches!(outcome_label.integrity, IntegrityLevel::Untrusted) {
        return true;
    }
    let revealed: Vec<MarkingId> = policy
        .markings
        .iter()
        .filter(|marking| host.reveals(actor, marking.id.as_str()))
        .map(|marking| marking.id.clone())
        .collect();
    let Ok(clearance) = catalog.label(&revealed) else {
        return true;
    };
    !catalog.flows_to(&outcome_label, &clearance)
}

#[doc = " Build the constant-shape opaque receipt for an uncleared caller."]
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

pub(super) fn confidential_outcome_markings(action: &ActionRoot) -> Option<Vec<MarkingId>> {
    if action.effect_program.is_some() || action.synchronous_rule.is_some() {
        return None;
    }
    let JsonValue::Object(ext) = action.extensions.as_ref()?.get(V2_EXTENSION)? else {
        return None;
    };
    let JsonValue::Object(decl) = ext.get("action")? else {
        return None;
    };
    let raw = decl.get("confidentialOutcome")?;
    if matches!(raw, JsonValue::Null) {
        return None;
    }
    let JsonValue::Array(items) = raw else {
        return Some(vec![MarkingId(String::new())]);
    };
    if items.is_empty() {
        return Some(vec![MarkingId(String::new())]);
    }
    let mut out = Vec::with_capacity(items.len());
    for item in items {
        if let JsonValue::String(id) = item
            && !id.trim().is_empty()
        {
            out.push(MarkingId(id.clone()));
        } else {
            return Some(vec![MarkingId(String::new())]);
        }
    }
    Some(out)
}
