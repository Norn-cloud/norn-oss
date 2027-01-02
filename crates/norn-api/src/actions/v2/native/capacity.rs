use http::StatusCode;
use norn_cell::{MAIN_WORLD, engine::SqlEngine};
use norn_ir::v2::decision::CapacityGoal;
use serde::Deserialize;
use serde_json::{Value, value::RawValue};

use crate::actions::{ActionReceipt, MAX_ACTION_BODY_BYTES};
use crate::host::DevHost;
use crate::object_routes::{ObjectAccess, snapshot_moved, version_of};
use crate::refusal::Refusal;
use crate::scope::ScopeQuery;

const SNAPSHOT_ATTEMPTS: usize = 4;

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Selection {
    view_id: String,
    certificate_id: String,
    goal: CapacityGoal,
    index: u16,
    #[serde(default)]
    recover_only: bool,
    call: Box<RawValue>,
}

pub(in crate::actions::v2) fn apply<E: SqlEngine>(
    host: &DevHost<E>,
    actor: Option<&str>,
    access: &dyn ObjectAccess,
    action: &str,
    body: &str,
    now: u64,
) -> (StatusCode, String) {
    let moved = snapshot_moved().code;
    let mut before = version(host);
    let mut result = checked(host, actor, access, action, body, now);
    for _ in 1..SNAPSHOT_ATTEMPTS {
        let after = version(host);
        if before == after || !matches!(&result, Err(refusal) if refusal.code == moved) {
            break;
        }
        before = after;
        result = checked(host, actor, access, action, body, now);
    }
    super::response(result)
}

fn version<E: SqlEngine>(host: &DevHost<E>) -> Option<impl PartialEq> {
    version_of(&host.cell().ok()?.owner().read()).ok()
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
    let mut msg = super::request(action, selection.call.get(), false)?;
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
    msg.idempotency_key = norn_ir::canonical::domain_hash_hex(
        b"norn.capacity.selection.v1",
        &(
            host.scope().key(),
            &subject,
            &msg.idempotency_key,
            &selection.view_id,
            &selection.certificate_id,
            &selection.goal,
            selection.index,
        ),
    )
    .map_err(Refusal::host)?;
    let record_key = format!("{action}/{}", msg.idempotency_key);
    let scope = ScopeQuery {
        org_id: Some(host.scope().org_id.clone()),
        environment_id: Some(host.scope().environment_id.clone()),
    };
    crate::view_routes::authorize_view(
        &host.reads_with_writes(),
        (&scope, actor),
        &selection.view_id,
        access,
    )?;
    let prior_version = {
        let cell = host.cell()?;
        let read = cell.owner().read();
        read.version(MAIN_WORLD, norn_kernel::ACTION_CALL_TYPE, &record_key)
            .map_err(Refusal::host)?
    };
    if prior_version > 0 {
        return super::execute(
            host,
            subject,
            msg,
            now,
            super::Execution::Replay,
            None,
            None,
        );
    }
    if selection.recover_only {
        return Err(Refusal::invalid(
            "no committed capacity receipt matches this selection",
        ));
    }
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
    super::execute(
        host,
        subject,
        msg,
        now,
        super::Execution::Commit,
        None,
        Some(snapshot),
    )
}
