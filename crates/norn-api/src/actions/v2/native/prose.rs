use std::collections::{BTreeMap, BTreeSet};

use norn_cell::{HostReader, MAIN_WORLD, engine::SqlEngine};
use norn_ir::ActionRoot;
use norn_ir::v2::claims::ActionContractV2;
use norn_ir::v2::ty::CoreType;
use norn_kernel::action_commit::v2_exec::V2_EXTENSION;
use norn_kernel::{ACTION_CALL_TYPE, ActionCallRecord};
use serde::Deserialize;
use serde_json::json;

use super::{Execution, Snapshot, execute, installed, request, run, verified_subject};
use crate::actions::ActionReceipt;
use crate::host::DevHost;
use crate::refusal::Refusal;

#[derive(Deserialize)]
struct Extension {
    action: Declaration,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Declaration {
    contract: ActionContractV2,
    input_schema: BTreeMap<String, CoreType>,
}

pub(crate) struct ProseEdit {
    pub(crate) object_type: String,
    pub(crate) field: String,
    pub(crate) max_bytes: usize,
    action_id: String,
    binding: String,
    input: String,
}

pub(crate) struct Ground {
    pub(crate) last: u64,
    pub(crate) earlier: Option<u64>,
    pub(crate) expected: Option<Snapshot>,
}

impl ProseEdit {
    fn generated(action: &ActionRoot) -> Option<Self> {
        let raw = action.extensions.as_ref()?.get(V2_EXTENSION)?;
        let field = raw.as_object()?.get("proseEdit")?.as_str()?.to_owned();
        let declared = raw.decode::<Extension>().ok()?.action;
        let binding = declared.contract.bindings.into_iter().next()?;
        let (input, max_bytes) = declared.input_schema.into_iter().find_map(|(name, ty)| {
            if let CoreType::Text { max_bytes } = ty {
                Some((name, usize::try_from(max_bytes).ok()?))
            } else {
                None
            }
        })?;
        Some(Self {
            object_type: binding.object_type.0,
            field,
            max_bytes,
            action_id: action.action_id.clone(),
            binding: binding.name,
            input,
        })
    }

    fn body(&self, id: &str, text: &str, idempotency_key: Option<&str>) -> String {
        json!({
            "ids": BTreeMap::from([(self.binding.as_str(), id)]),
            "input": BTreeMap::from([(self.input.as_str(), text)]),
            "idempotencyKey": idempotency_key,
        })
        .to_string()
    }
}

pub(crate) fn editor<E: SqlEngine>(
    host: &DevHost<E>,
    object_type: &str,
    field: &str,
) -> Result<Option<ProseEdit>, Refusal> {
    let _epoch = host.definition_read()?;
    let mut mount = host.hosted_v2.lock().map_err(Refusal::host)?;
    let cell = host.cell()?;
    let retained = installed(&mut mount, &cell, None)?;
    let suffix = format!(".{field}.edit");
    for (action_id, action) in &retained.actions {
        if action_id.ends_with(&suffix)
            && let Some(edit) = ProseEdit::generated(action.root()?)
            && edit.object_type == object_type
            && edit.field == field
        {
            return Ok(Some(edit));
        }
    }
    Ok(None)
}

pub(crate) fn under_epoch<E: SqlEngine>(
    host: &DevHost<E>,
    actions: &BTreeSet<&str>,
) -> Result<BTreeMap<String, ProseEdit>, Refusal> {
    let mut mount = host.hosted_v2.lock().map_err(Refusal::host)?;
    let cell = host.cell()?;
    let retained = installed(&mut mount, &cell, None)?;
    let mut found = BTreeMap::new();
    for action_id in actions {
        if let Some(action) = retained.actions.get(*action_id)
            && let Some(edit) = ProseEdit::generated(action.root()?)
        {
            found.insert((*action_id).to_owned(), edit);
        }
    }
    Ok(found)
}

pub(crate) fn admits<E: SqlEngine>(
    host: &DevHost<E>,
    actor: Option<&str>,
    edit: &ProseEdit,
    id: &str,
    text: &str,
    now: u64,
) -> Result<(), Refusal> {
    let body = edit.body(id, text, None);
    run(host, actor, &edit.action_id, &body, now, true, None).map(|_receipt| ())
}

pub(crate) fn written<E: SqlEngine>(
    reader: &HostReader<'_, E>,
    actor: &str,
    edit: &ProseEdit,
    id: &str,
    idempotency_key: &str,
) -> Result<Option<u64>, Refusal> {
    let key = format!("{}/{idempotency_key}", edit.action_id);
    let Some(row) = reader
        .object(MAIN_WORLD, ACTION_CALL_TYPE, &key)
        .map_err(Refusal::host)?
    else {
        return Ok(None);
    };
    let own = ActionCallRecord::from_values(&row.values).is_some_and(|call| {
        call.actor == actor
            && call.object.object_type.as_str() == edit.object_type
            && call.object.key == id
    });
    if !own {
        return Ok(None);
    }
    let receipt = reader
        .receipt_for_fact_version(MAIN_WORLD, ACTION_CALL_TYPE, &key, row.version)
        .map_err(Refusal::host)?;
    Ok(receipt
        .body
        .written
        .iter()
        .find(|row| row.object_type == edit.object_type && row.key == id)
        .map(|row| row.version))
}

pub(crate) fn commit<E: SqlEngine>(
    host: &DevHost<E>,
    actor: Option<&str>,
    edit: &ProseEdit,
    id: &str,
    (text, idempotency_key): (&str, &str),
    now: u64,
    ground: &Ground,
) -> Result<ActionReceipt, Refusal> {
    let expected = ground.expected;
    if !crate::prose_guard::grounded(ground.last, ground.earlier, expected.is_some()) {
        return Err(Refusal::host("the edit lost the text it was based on"));
    }
    let subject = verified_subject(host, actor)?;
    let body = edit.body(id, text, Some(idempotency_key));
    let msg = request(&edit.action_id, &body, false)?;
    execute(host, subject, msg, now, Execution::Commit, None, expected)?
        .ok_or_else(|| Refusal::host("missing action receipt"))
}
