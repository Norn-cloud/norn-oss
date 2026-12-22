pub(super) mod capacity;
pub(super) mod review;

use std::collections::BTreeMap;
use std::sync::Arc;

use http::StatusCode;
use norn_cell::reactive::{DecodeBudget, ReactiveLimits};
use norn_cell::{HistoricalEvidence, KnowledgeCutoff, MAIN_WORLD, Receipt, engine::SqlEngine};
use norn_cell_wasm::ActionMsg;
use norn_ir::v2::claims::{ActionContractV2, BindingMode};
use norn_ir::{ResourceLimitProfile, RuntimeObject, RuntimeValue};
use norn_kernel::action_commit::v2_exec::V2_EXTENSION;
use norn_kernel::{
    ActionAuthorizer as _, ActionAuthzRequest, ActionCall, ActionOutcome, CellHost as _,
    DecisionTurn, FactKey, LogicalTime, Refusable as _, World, commit_action,
};

use super::{Mount, message, original_receipt, output, response as wire};
use crate::actions::{
    ActionCallOutcome, ActionCommit, ActionReceipt, MAX_IDEMPOTENCY_KEY_BYTES,
    MAX_IDEMPOTENCY_KEY_CHARS, confidential,
    timers::{RetainedActions, load_retained_actions},
};
use crate::authz::KernelAuthorizer;
use crate::host::{ActionCell, DevHost};
use crate::refusal::Refusal;

pub(super) fn http<E: SqlEngine>(
    host: &DevHost<E>,
    actor: Option<&str>,
    action: &str,
    body: &str,
    now: u64,
    preview: bool,
) -> (StatusCode, String) {
    response(run(host, actor, action, body, now, preview, None))
}

fn response(result: Result<Option<ActionReceipt>, Refusal>) -> (StatusCode, String) {
    match result {
        Ok(Some(done)) => wire::committed(&done.output, &done.receipt.receipt_hash),
        Ok(None) => wire::preflight(),
        Err(error) => wire::denied(
            StatusCode::from_u16(error.status).unwrap_or(StatusCode::INTERNAL_SERVER_ERROR),
            &error,
        ),
    }
}

fn request(action: &str, body: &str, preview: bool) -> Result<ActionMsg, Refusal> {
    let msg = message(
        action,
        if preview { "preflight" } else { "" },
        body.as_bytes(),
    )
    .map_err(|error| {
        Refusal::new(
            super::status(&error),
            &error.code,
            error.message,
            error.explanation,
        )
    })?;
    let key = &msg.idempotency_key;
    if (!preview && key.trim().is_empty())
        || key.len() > MAX_IDEMPOTENCY_KEY_BYTES
        || key.chars().count() > MAX_IDEMPOTENCY_KEY_CHARS
        || key.starts_with(crate::principal::TIMER_KEY_PREFIX)
    {
        return Err(Refusal::new(
            StatusCode::BAD_REQUEST,
            "action.idempotency_key",
            "invalid idempotency key",
            "supply a nonblank, bounded key outside the timer namespace",
        ));
    }
    Ok(msg)
}

#[cfg(feature = "scenario-harness")]
#[derive(Default)]
pub(crate) struct ScenarioActions(std::sync::Mutex<Option<Arc<RetainedActions>>>);

#[cfg(feature = "scenario-harness")]
impl ScenarioActions {
    pub(crate) fn attach(
        self: &Arc<Self>,
        host: &DevHost<norn_cell::engine::NativeEngine>,
    ) -> Result<(), Refusal> {
        host.hosted_v2.lock().map_err(Refusal::host)?.scenario = Some(Arc::clone(self));
        Ok(())
    }

    fn load<E: SqlEngine>(&self, cell: &ActionCell<E>) -> Result<Arc<RetainedActions>, Refusal> {
        let mut slot = self.0.lock().map_err(Refusal::host)?;
        if let Some(retained) = slot.as_ref() {
            return Ok(Arc::clone(retained));
        }
        let retained = Arc::new(load_retained_actions(cell)?);
        *slot = Some(Arc::clone(&retained));
        Ok(retained)
    }
}

pub(crate) enum Attempted {
    Undeclared,
    Recordless,
    Unplaced,
    On { object_type: String, id: String },
}

pub(crate) fn attempted<E: SqlEngine>(
    host: &DevHost<E>,
    action: &str,
    verb: &str,
    body: &str,
) -> Option<Attempted> {
    let retained = {
        let mut mount = host.hosted_v2.lock().ok()?;
        let cell = host.cell().ok()?;
        installed(&mut mount, &cell, None).ok()?
    };
    let Some((_artifact, declared)) = retained.actions.get(action) else {
        return Some(Attempted::Undeclared);
    };
    if confidential::confidential_outcome_markings(declared).is_some() {
        return None;
    }
    let contract = declared
        .extensions
        .as_ref()?
        .get(V2_EXTENSION)?
        .as_object()?
        .get("action")?
        .as_object()?
        .get("contract")?
        .decode::<ActionContractV2>()
        .ok()?;
    let primary = BindingMode::PRIMARY_ORDER.into_iter().find_map(|mode| {
        contract
            .bindings
            .iter()
            .find(|binding| binding.mode == mode)
    });
    let Some(binding) = primary else {
        return Some(Attempted::Recordless);
    };
    let placed = target(verb, body, &binding.name, binding.object_type.as_str());
    Some(
        placed.map_or(Attempted::Unplaced, |(object_type, id)| Attempted::On {
            object_type,
            id,
        }),
    )
}

fn target(verb: &str, body: &str, binding: &str, object_type: &str) -> Option<(String, String)> {
    let body: serde_json::Value = serde_json::from_str(body).ok()?;
    let text = |value: &serde_json::Value| value.as_str().map(str::to_owned);
    if verb == "accept-review" {
        let evidence = body.get("evidence")?;
        return text(evidence.get("objectType")?).zip(text(evidence.get("key")?));
    }
    let call = if verb == "apply-capacity" {
        body.get("call")?
    } else {
        &body
    };
    text(call.get("ids")?.get(binding)?).map(|id| (object_type.to_owned(), id))
}

fn installed<E: SqlEngine>(
    mount: &mut Mount,
    cell: &ActionCell<E>,
    version: Option<u64>,
) -> Result<Arc<RetainedActions>, Refusal> {
    let (active, digest) = cell
        .owner()
        .read()
        .active_definitions_identity()
        .map_err(Refusal::host)?
        .ok_or_else(|| {
            Refusal::new(
                StatusCode::NOT_FOUND,
                "route.v2_not_mounted",
                "no installed definitions",
                "install definitions before calling an action",
            )
        })?;
    if version.is_some_and(|pin| pin != active) {
        return Err(Refusal::new(
            StatusCode::CONFLICT,
            "definitions.version_conflict",
            "the definitions pin is stale",
            "refresh the active definitions",
        ));
    }
    if let Some(retained) = &mount.native
        && retained.version == active
        && retained.receipt_sha256 == digest
    {
        return Ok(Arc::clone(retained));
    }
    #[cfg(feature = "scenario-harness")]
    let retained = match &mount.scenario {
        Some(shared) => shared.load(cell)?,
        None => Arc::new(load_retained_actions(cell)?),
    };
    #[cfg(not(feature = "scenario-harness"))]
    let retained = Arc::new(load_retained_actions(cell)?);
    if retained.version != active || retained.receipt_sha256 != digest {
        return Err(Refusal::host("definitions changed during action mount"));
    }
    mount.native = Some(Arc::clone(&retained));
    Ok(retained)
}

pub(crate) fn call_pinned<E: SqlEngine>(
    host: &DevHost<E>,
    hosted: &super::HostedCell,
    actor: Option<&str>,
    action_id: &str,
    body: &str,
    now_ms: u64,
    version: Option<u64>,
) -> Result<ActionReceipt, Refusal> {
    let principal = actor
        .and_then(|id| hosted.principal(host, id))
        .ok_or_else(|| {
            Refusal::new(
                StatusCode::FORBIDDEN,
                "authz.unverified",
                "no verified principal",
                "sign in before calling an action",
            )
        })?;
    let msg = request(action_id, body, false)?;
    let subject = principal.subject.clone();
    let readable = |cell: &super::Cell<E>, key: &norn_kernel::FactKey| {
        super::key_readable(
            host,
            &crate::policy::PolicyObjectAccess,
            &subject,
            cell,
            key,
        )
    };
    let caller = super::Caller {
        principal,
        now_ms,
        permitted: false,
        readable: &readable,
    };
    let _epoch = host.definition_read()?;
    let mut cell = host.cell()?;
    if let Some(pin) = version
        && cell
            .owner()
            .read()
            .active_definitions_version()
            .map_err(Refusal::host)?
            != Some(pin)
    {
        return Err(Refusal::new(
            StatusCode::CONFLICT,
            "definitions.version_conflict",
            "the definitions pin is stale",
            "refresh the active definitions",
        ));
    }
    let (done, stored, outcome) = hosted
        .commit_with_receipt(&mut *cell, &caller, &msg)
        .map_err(|error| {
            hosted.project_error(*error, super::may_disclose(host, &subject, action_id))
        })?;
    pinned_receipt(&cell, &msg, done, &stored, outcome)
}

fn pinned_receipt<E: SqlEngine>(
    cell: &ActionCell<E>,
    msg: &ActionMsg,
    done: super::Committed,
    stored: &Receipt,
    outcome: ActionCallOutcome,
) -> Result<ActionReceipt, Refusal> {
    let reader = cell.owner().read();
    let record_key = format!("{}/{}", msg.action_id, msg.idempotency_key);
    let record = reader
        .object(MAIN_WORLD, norn_kernel::ACTION_CALL_TYPE, &record_key)
        .map_err(|_error| receipt_unavailable())?
        .and_then(|row| norn_kernel::ActionCallRecord::from_values(&row.values))
        .ok_or_else(receipt_unavailable)?;
    let definitions_version = stored.body.definitions_version;
    let model_hash = reader
        .installed_definitions(Some(definitions_version))
        .map_err(|_error| receipt_unavailable())?
        .ok_or_else(receipt_unavailable)?
        .model_hash;
    let version = target_version(cell, stored, &record.object)?;
    Ok(ActionReceipt {
        outcome,
        action_id: record.action_id,
        idempotency_key: msg.idempotency_key.clone(),
        object_type: record.object.object_type.0,
        object_id: record.object.key,
        version,
        receipt: ActionCommit {
            commit_seq: stored.body.commit_seq,
            receipt_hash: done.receipt_hash,
            definitions_version,
            model_hash,
        },
        output: RuntimeValue::Object(
            done.output
                .into_iter()
                .map(|(name, row)| (name, RuntimeValue::Object(row)))
                .collect(),
        ),
    })
}

fn verified_subject<E: SqlEngine>(
    host: &DevHost<E>,
    actor: Option<&str>,
) -> Result<String, Refusal> {
    let actor = actor
        .and_then(|id| host.authorizer.verified_principal(id))
        .filter(|principal| !crate::principal::is_reserved_principal(&principal.subject))
        .ok_or_else(|| {
            Refusal::new(
                StatusCode::FORBIDDEN,
                "authz.unverified",
                "no verified principal",
                "sign in before calling an action",
            )
        })?;
    Ok(actor.subject)
}

pub(crate) fn run<E: SqlEngine>(
    host: &DevHost<E>,
    actor: Option<&str>,
    action_id: &str,
    body: &str,
    now: u64,
    preview: bool,
    version: Option<u64>,
) -> Result<Option<ActionReceipt>, Refusal> {
    let subject = verified_subject(host, actor)?;
    let msg = request(action_id, body, preview)?;
    execute(
        host,
        subject,
        msg,
        now,
        if preview {
            Execution::Preview
        } else {
            Execution::Commit
        },
        version,
        None,
    )
}

#[derive(Clone, Copy)]
enum Execution {
    Preview,
    Replay,
    Commit,
}

type Snapshot = (u64, Option<(u64, u64)>);

fn execute<E: SqlEngine>(
    host: &DevHost<E>,
    subject: String,
    msg: ActionMsg,
    now: u64,
    mode: Execution,
    version: Option<u64>,
    expected: Option<Snapshot>,
) -> Result<Option<ActionReceipt>, Refusal> {
    let name = msg.action_id.clone();
    let action_id = name.as_str();
    let _epoch = host.definition_read()?;
    let mut mount = host.hosted_v2.lock().map_err(Refusal::host)?;
    let mut cell = host.cell()?;
    if let Some(snapshot) = expected
        && (mount.pinned.is_some()
            || crate::object_routes::version_of(&cell.owner().read())? != snapshot)
    {
        return Err(crate::object_routes::snapshot_moved());
    }
    let retained = installed(&mut mount, &cell, version)?;
    let key = mount.receipt_handle_key().map_err(Refusal::host)?;
    drop(mount);
    retained.check_authority(host)?;
    let (artifact, action) = retained.actions.get(action_id).ok_or_else(|| {
        Refusal::new(
            StatusCode::BAD_REQUEST,
            "action.unknown",
            "unknown action",
            "use an installed action id",
        )
    })?;
    let call = build_call(host, artifact, action, msg, subject, now);
    if matches!(mode, Execution::Commit) {
        cell.advance_to(call.turn.now);
    }
    let model = cell.owner().model().clone();
    let catalog = model.action_catalog();
    let authority = KernelAuthorizer(
        host.authorizer.as_ref(),
        host.scope(),
        Some(&retained.policy),
    );
    let result = cell
        .with_definitions_version(retained.version, |cell| match mode {
            Execution::Preview => {
                norn_kernel::action_commit::preflight_action(cell, &catalog, &call, &authority)
                    .map(|()| None)
            }
            Execution::Replay => norn_kernel::action_commit::v2_exec::replay_action(
                cell, &catalog, &call, &authority,
            )
            .map(Some),
            Execution::Commit => commit_action(cell, &catalog, &call, &authority).map(Some),
        })
        .map_err(Refusal::host)?
        .map_err(|err| {
            let detail = super::may_disclose(host, &call.actor, action_id);
            Refusal::from_action_host_error(&err)
                .unwrap_or_else(|| Refusal::from_kernel(err.refusal(), detail))
        })?;
    let Some(outcome) = result else {
        return Ok(None);
    };
    if confidential::should_redact_outcome(host, &retained.policy, action, &call.actor)
        || matches!(&outcome, ActionOutcome::Replayed { record }
            if record.effect_kind() == Some(norn_kernel::CONFIDENTIAL_REFUSED_EFFECT)
                || !same_outcome_policy(&cell, &call))
    {
        return Ok(Some(confidential::opaque_receipt(
            action_id,
            &call.idempotency_key,
            &outcome,
            key.as_slice(),
        )));
    }
    receipt(host, &cell, &retained, &call, outcome, key.as_slice()).map(Some)
}

fn same_outcome_policy<E: SqlEngine>(cell: &ActionCell<E>, call: &ActionCall<'_>) -> bool {
    let key = format!("{}/{}", call.action.action_id, call.idempotency_key);
    let read = cell.owner().read();
    let ty = norn_kernel::ACTION_CALL_TYPE;
    let Ok(version) = read.version(MAIN_WORLD, ty, &key) else {
        return false;
    };
    let Ok(Some(recorded)) = read.fact_occurrence_markings(MAIN_WORLD, ty, &key, Some(version))
    else {
        return false;
    };
    let current = confidential::confidential_outcome_markings(call.action)
        .unwrap_or_default()
        .into_iter()
        .map(|marking| marking.0)
        .collect::<std::collections::BTreeSet<_>>();
    recorded == current
}

pub(super) fn receipt_unavailable() -> Refusal {
    let mut refusal = Refusal::new(
        StatusCode::SERVICE_UNAVAILABLE,
        "action.receipt_unavailable",
        "the action was recorded but its receipt is unavailable",
        "retry the same action with the original input and idempotency key",
    );
    refusal.retryable = true;
    refusal
}

fn build_call<'a, E: SqlEngine>(
    host: &DevHost<E>,
    artifact: &'a norn_ir::ArtifactEnvelope,
    action: &'a norn_ir::ActionRoot,
    msg: ActionMsg,
    actor: String,
    now: u64,
) -> ActionCall<'a> {
    let turn = DecisionTurn {
        id: format!("{}/{}", action.action_id, msg.idempotency_key),
        now: LogicalTime::from_millis(now),
        world: World::Main,
        consumes: None,
    };
    ActionCall {
        action,
        action_artifact_id: &artifact.artifact_id,
        action_version: &artifact.version,
        scope: call_scope(host),
        actor,
        approved_intent: None,
        object_type: None,
        trace: None,
        turn,
        idempotency_key: msg.idempotency_key,
        input: call_input(msg.ids, msg.input),
    }
}

fn call_scope<E: SqlEngine>(host: &DevHost<E>) -> BTreeMap<String, String> {
    BTreeMap::from([
        ("orgId".to_owned(), host.scope().org_id.clone()),
        (
            "environmentId".to_owned(),
            host.scope().environment_id.clone(),
        ),
    ])
}

fn call_input(ids: BTreeMap<String, String>, input: RuntimeObject) -> RuntimeObject {
    let ids = ids
        .into_iter()
        .map(|(name, id)| (name, RuntimeValue::String(id)))
        .collect();
    RuntimeObject::from([
        ("ids".to_owned(), RuntimeValue::Object(ids)),
        ("input".to_owned(), RuntimeValue::Object(input)),
    ])
}

pub(super) fn authorizes<E: SqlEngine>(
    host: &DevHost<E>,
    subject: &str,
    msg: &ActionMsg,
    target: &FactKey,
) -> Option<bool> {
    let _epoch = host.definition_read().ok()?;
    let mut mount = host.hosted_v2.lock().ok()?;
    let cell = host.cell().ok()?;
    let retained = installed(&mut mount, &cell, None).ok()?;
    drop(mount);
    retained.check_authority(host).ok()?;
    let (_, action) = retained.actions.get(&msg.action_id)?;
    let values = cell.load(target).ok()?.values;
    let scope = call_scope(host);
    let input = call_input(msg.ids.clone(), msg.input.clone());
    let authority = KernelAuthorizer(
        host.authorizer.as_ref(),
        host.scope(),
        Some(&retained.policy),
    );
    let verdict = authority.authorize(&ActionAuthzRequest {
        action,
        scope: &scope,
        actor: subject,
        input: &input,
        target,
        target_values: values.as_ref(),
    });
    Some(verdict.is_ok())
}

fn receipt<E: SqlEngine>(
    host: &DevHost<E>,
    cell: &ActionCell<E>,
    retained: &RetainedActions,
    call: &ActionCall<'_>,
    outcome: ActionOutcome,
    key: &[u8],
) -> Result<ActionReceipt, Refusal> {
    let store = cell.owner();
    let (outcome, record, stored, version) = match outcome {
        ActionOutcome::Committed {
            receipt,
            record,
            target_version,
        } => {
            let stored = store
                .read()
                .receipt_at(receipt.seq.0)
                .map_err(|_error| receipt_unavailable())?
                .ok_or_else(receipt_unavailable)?;
            (
                ActionCallOutcome::Committed,
                record,
                stored,
                target_version.0,
            )
        }
        ActionOutcome::Replayed { record } => {
            let stored = original_receipt(store, &record.action_id, &call.idempotency_key)
                .map_err(|_error| receipt_unavailable())?;
            let version = target_version(cell, &stored, &record.object)?;
            (ActionCallOutcome::Replayed, record, stored, version)
        }
    };
    let definitions_version = stored.body.definitions_version;
    let model_hash = if definitions_version == retained.version {
        retained.model_hash.clone()
    } else {
        store
            .read()
            .installed_definitions(Some(definitions_version))
            .map_err(|_error| receipt_unavailable())?
            .ok_or_else(receipt_unavailable)?
            .model_hash
    };
    let output = if definitions_version == retained.version {
        output::project(host, cell, call, &record, &stored, &retained.policy)
    } else {
        RuntimeValue::Object(RuntimeObject::new())
    };
    let handle = norn_cell::compute::lineage::keyed_receipt_handle(key, &stored.hash);
    Ok(ActionReceipt {
        outcome,
        action_id: record.action_id,
        idempotency_key: call.idempotency_key.clone(),
        object_type: record.object.object_type.as_str().to_owned(),
        object_id: record.object.key,
        version,
        receipt: ActionCommit {
            commit_seq: stored.body.commit_seq,
            receipt_hash: format!("sha256:{handle}"),
            definitions_version,
            model_hash,
        },
        output,
    })
}

fn target_version<E: SqlEngine>(
    cell: &ActionCell<E>,
    stored: &Receipt,
    key: &norn_kernel::FactKey,
) -> Result<u64, Refusal> {
    let ty = key.object_type.as_str();
    if let Some(row) = stored.body.written.iter().find(|row| {
        row.key == key.key
            && (row.object_type == ty || cell.owner().model().is_a(&row.object_type, ty))
    }) {
        return Ok(row.version);
    }
    let mut budget = DecodeBudget::new(&ReactiveLimits::from_profile(
        &ResourceLimitProfile::norn_limits_v1(),
    ));
    let cutoff = KnowledgeCutoff {
        frontier: stored.body.commit_seq,
        recorded_at: LogicalTime::from_millis(stored.body.logical_time),
    };
    match cell
        .owner()
        .read()
        .fact_evidence_known_at_with_budget(MAIN_WORLD, ty, &key.key, cutoff, &mut budget)
        .map_err(|_error| receipt_unavailable())?
    {
        HistoricalEvidence::Found(fact) => Ok(fact.snapshot().version),
        HistoricalEvidence::Missing => Ok(0),
        HistoricalEvidence::Exhausted => Err(receipt_unavailable()),
    }
}
