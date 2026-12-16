use http::StatusCode;
use norn_cell::engine::SqlEngine;
use norn_ir::v2::decision::CapacityGoal;
use serde::Deserialize;
use serde_json::{Value, value::RawValue};

use crate::actions::{ActionReceipt, MAX_ACTION_BODY_BYTES};
use crate::host::DevHost;
use crate::object_routes::{ObjectAccess, snapshot_moved, version_of};
use crate::refusal::Refusal;
use crate::scope::ScopeQuery;

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Selection {
    view_id: String,
    certificate_id: String,
    goal: CapacityGoal,
    index: u16,
    call: Box<RawValue>,
}

pub(in crate::actions::v2) fn apply<E: SqlEngine>(
    host: &DevHost<E>,
    actor: Option<&str>,
    access: &dyn ObjectAccess,
    action: &str,
    body: &str,
    now: u64,
) -> (StatusCode, Value) {
    super::response(checked(host, actor, access, action, body, now))
}

fn checked<E: SqlEngine>(
    host: &DevHost<E>,
    actor: Option<&str>,
    access: &dyn ObjectAccess,
    action: &str,
    body: &str,
    now: u64,
) -> Result<Option<ActionReceipt>, Refusal> {
    let subject = super::verified_subject(host, actor)?;
    if body.len() > MAX_ACTION_BODY_BYTES {
        return Err(Refusal::invalid("capacity selection too large"));
    }
    let selection: Selection = serde_json::from_str(body)
        .map_err(|_error| Refusal::invalid("invalid capacity selection"))?;
    let msg = super::request(action, selection.call.get(), false)?;
    let target = selection
        .goal
        .target
        .as_ref()
        .ok_or_else(|| Refusal::invalid("missing action binding"))?;
    let units = selection
        .goal
        .alternatives
        .get(usize::from(selection.index))
        .and_then(|row| row.first())
        .ok_or_else(|| Refusal::invalid("invalid capacity alternative"))?;
    if target.action_id != action
        || msg.ids != target.ids
        || msg.input.len() != 1
        || msg
            .input
            .get(&target.input)
            .and_then(norn_ir::RuntimeValue::as_i64)
            != Some(i64::from(*units))
    {
        return Err(Refusal::invalid(
            "action does not match the decision target",
        ));
    }
    let scope = ScopeQuery {
        org_id: Some(host.scope().org_id.clone()),
        environment_id: Some(host.scope().environment_id.clone()),
    };
    let snapshot = version_of(&host.cell()?.owner().read())?;
    let answer = crate::view_routes::query_decision(
        host,
        (&scope, actor),
        &selection.view_id,
        &serde_json::to_string(&selection.goal).map_err(Refusal::host)?,
        access,
    )?;
    if answer.get("certificateId").and_then(Value::as_str)
        != Some(selection.certificate_id.as_str())
        || !answer
            .pointer("/forecast/frontier")
            .and_then(Value::as_array)
            .is_some_and(|frontier| {
                frontier.iter().any(|entry| {
                    entry.get("index").and_then(Value::as_u64) == Some(u64::from(selection.index))
                })
            })
    {
        return Err(snapshot_moved());
    }
    super::execute(host, subject, msg, now, false, None, Some(snapshot))
}
