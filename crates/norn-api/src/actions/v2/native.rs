pub(super) mod capacity;
mod personal;
pub(super) mod review;

use std::collections::BTreeMap;
use std::sync::Arc;

use http::StatusCode;
use norn_cell::reactive::{DecodeBudget, ReactiveLimits};
use norn_cell::{
    ActionSight, HistoricalEvidence, KnowledgeCutoff, MAIN_WORLD, Receipt, engine::SqlEngine,
};
use norn_cell_wasm::{ActionMsg, call_input};
use norn_ir::Keyed as _;
use norn_ir::{ResourceLimitProfile, RuntimeObject, RuntimeValue};
use norn_kernel::{
    ActionAuthorizer as _, ActionAuthzRequest, ActionCall, ActionOutcome, ActionRefusal,
    CellHost as _, DecisionRefusal, DecisionTurn, FactKey, LogicalTime, Refusable as _,
    SeenRecords, World, commit_action,
};

use super::{Mount, asked, original_receipt, output, response as wire};
use crate::actions::{
    ActionCallOutcome, ActionCommit, ActionReceipt, MAX_IDEMPOTENCY_KEY_BYTES,
    MAX_IDEMPOTENCY_KEY_CHARS, confidential,
    timers::{RetainedAction, RetainedActions, load_retained_actions},
};
use crate::authz::KernelAuthorizer;
use crate::host::{ActionCell, DevHost};
use crate::object_routes::unless_failed;
use crate::refusal::{Refusal, codes::CELL_BUSY};

pub(super) fn http<E: SqlEngine>(
    host: &DevHost<E>,
    actor: Option<&str>,
    action: &str,
    body: &str,
    now: u64,
    preview: bool,
) -> (StatusCode, String) {
    response(crate::personal::directly(|| {
        run(host, actor, action, body, now, preview, None)
    }))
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

pub(super) struct Asked {
    msg: ActionMsg,
    seen: Option<BTreeMap<String, String>>,
    outcome: Option<confidential::OutcomeChoice>,
}

impl Asked {
    pub(super) const fn new(
        msg: ActionMsg,
        seen: Option<BTreeMap<String, String>>,
        outcome: Option<confidential::OutcomeChoice>,
    ) -> Self {
        Self { msg, seen, outcome }
    }

    pub(super) fn unmarked(self) -> Option<ActionMsg> {
        (self.seen.is_none() && self.outcome.is_none()).then_some(self.msg)
    }
}

impl std::ops::Deref for Asked {
    type Target = ActionMsg;

    fn deref(&self) -> &ActionMsg {
        &self.msg
    }
}

impl std::ops::DerefMut for Asked {
    fn deref_mut(&mut self) -> &mut ActionMsg {
        &mut self.msg
    }
}

fn unmarked(asked: Asked) -> Result<ActionMsg, Refusal> {
    asked
        .unmarked()
        .ok_or_else(|| Refusal::invalid("seen and outcome are not accepted here"))
}

fn request(action: &str, body: &str, preview: bool) -> Result<Asked, Refusal> {
    let msg = asked(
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
        || norn_ir::canonical::nfc(key) != *key
    {
        return Err(Refusal::new(
            StatusCode::BAD_REQUEST,
            "action.idempotency_key",
            "invalid idempotency key",
            "supply a nonblank, bounded key in Unicode Normalization Form C, outside the timer namespace",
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

pub(in crate::actions) fn installed<E: SqlEngine>(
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

pub(crate) fn binding_types<E: SqlEngine>(
    host: &DevHost<E>,
    action_id: &str,
) -> Result<BTreeMap<String, String>, Refusal> {
    let _epoch = host.definition_read()?;
    let mut mount = host.hosted_v2.lock().map_err(Refusal::host)?;
    let cell = host.cell()?;
    let retained = installed(&mut mount, &cell, None)?;
    let contract = retained
        .actions
        .get(action_id)
        .map(RetainedAction::root)
        .transpose()?
        .and_then(crate::actions::timers::v2_contract);
    Ok(contract
        .into_iter()
        .flat_map(|contract| contract.bindings)
        .map(|binding| (binding.name, binding.object_type.0))
        .keyed())
}

pub(crate) fn called<E: SqlEngine>(
    host: &DevHost<E>,
    action_id: &str,
) -> Result<Option<crate::actions::Called>, Refusal> {
    let _epoch = host.definition_read()?;
    let mut mount = host.hosted_v2.lock().map_err(Refusal::host)?;
    let cell = host.cell()?;
    let retained = installed(&mut mount, &cell, None)?;
    let model = cell.owner().model();
    Ok(retained
        .actions
        .get(action_id)
        .map(RetainedAction::root)
        .transpose()?
        .and_then(|action| {
            let binding = crate::actions::timers::primary_binding(action)?;
            Some(crate::actions::Called {
                binding: binding.name,
                object_type: binding.object_type.0,
                posts_quantity: crate::actions::timers::posts_quantity(action),
                personal: crate::actions::timers::written_properties(action)
                    .into_iter()
                    .filter(|(_, kind, property)| model.personal_limit(kind, property).is_some())
                    .map(|(_, _, property)| property)
                    .collect(),
            })
        }))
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

type Snapshot = crate::object_routes::Version;

fn execute<E: SqlEngine>(
    host: &DevHost<E>,
    subject: String,
    msg: Asked,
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
        && crate::object_routes::version_of(&cell.owner().read())? != snapshot
    {
        return Err(crate::object_routes::snapshot_moved());
    }
    let retained = installed(&mut mount, &cell, version)?;
    let key = crate::actions::v2::receipt_key(host)?;
    drop(mount);
    retained.check_authority(host)?;
    let artifact = retained.actions.get(action_id).ok_or_else(|| {
        Refusal::new(
            StatusCode::BAD_REQUEST,
            "action.unknown",
            "unknown action",
            "use an installed action id",
        )
    })?;
    let action = artifact.root()?;
    let Asked {
        mut msg,
        seen,
        outcome,
    } = msg;
    let given = personal::inputs(
        host,
        &cell,
        action,
        (&msg.ids, &mut msg.input),
        matches!(mode, Execution::Preview),
    )?;
    let confidential = confidential::has_confidential_outcome(action);
    let opens = if matches!(mode, Execution::Preview) {
        None
    } else {
        confidential::opened(host, &retained.policy, action, &subject, outcome)?
    };
    if let personal::Inputs::Checked(inputs) = given {
        let called = format!("{action_id}/{}", msg.idempotency_key);
        let recorded = cell
            .owner()
            .read()
            .version(
                norn_cell::MAIN_WORLD,
                norn_kernel::ACTION_CALL_TYPE,
                &called,
            )
            .map_err(Refusal::host)?
            != 0;
        let call = build_call(
            host,
            artifact,
            action,
            msg,
            (subject, cell.owner().world()),
            now,
        );
        let checked = checked(host, &mut cell, &retained, &call)?;
        return Err(personal::needed(host, inputs, recorded, checked));
    }
    let (seen, _sight) = match mode {
        Execution::Commit => {
            let found = subjects(&cell, action, &msg.ids);
            let given = seen.map(|given| named_marks(action, &msg.ids, given));
            let shown = crate::seen::ShownNow::new(
                host,
                cell.owner(),
                &subject,
                (
                    given.as_deref().unwrap_or_default(),
                    found.as_deref().unwrap_or_default(),
                ),
            );
            let (seen, records) = match &shown {
                Ok(shown) => {
                    let (seen, versions) = match given {
                        Some(given) => {
                            match crate::seen::SeenMarks::new(host, key, retained.version)
                                .and_then(|marks| crate::seen::compared(shown, &marks, given))
                            {
                                Ok(compared) => compared,
                                Err(refusal) if refusal.code == CELL_BUSY => return Err(refusal),
                                Err(refusal) => {
                                    (SeenRecords::Unread(refusal.code), BTreeMap::new())
                                }
                            }
                        }
                        None => (SeenRecords::NotGiven, BTreeMap::new()),
                    };
                    let records = found.and_then(|subjects| shown.sights(subjects, &versions));
                    (seen, records.map_err(|refusal| refusal.code))
                }
                Err(refusal) => (
                    given.map_or(SeenRecords::NotGiven, |_given| {
                        SeenRecords::Unread(refusal.code.clone())
                    }),
                    Err(refusal.code.clone()),
                ),
            };
            let sight = ActionSight {
                call: format!("{action_id}/{}", msg.idempotency_key),
                records,
            };
            let kept = cell.owner().keep_sight(sight).map_err(Refusal::host)?;
            (seen, Some(kept))
        }
        Execution::Preview | Execution::Replay => (SeenRecords::NotGiven, None),
    };
    let call = ActionCall {
        seen,
        ..build_call(
            host,
            artifact,
            action,
            msg,
            (subject, cell.owner().world()),
            now,
        )
    };
    if matches!(mode, Execution::Commit) {
        cell.advance_to(call.turn.now);
    }
    let model = cell.owner().model().clone();
    let catalog = model.action_catalog();
    let told = std::cell::Cell::new(false);
    let authority = KernelAuthorizer(
        host.authorizer.as_ref(),
        host.scope(),
        Some(&retained.policy),
        opens.is_some().then_some(&told),
    );
    let keys = match given {
        personal::Inputs::Sealed(keys) => Some(keys),
        personal::Inputs::Plain | personal::Inputs::Checked(_) => None,
    };
    let mut cell = cell.directly(keys);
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
            if matches!(mode, Execution::Preview)
                && let ActionRefusal::Decision(DecisionRefusal::Host(error)) = &err
                && error.is_storage_failure()
            {
                return Refusal::host(error);
            }
            if let Some(purpose) = opens.as_ref().filter(|_purpose| told.get())
                && let Err(unopened) = confidential::record_opening(
                    host,
                    &mut cell,
                    (&catalog, &retained.policy),
                    &call,
                    purpose,
                )
            {
                return unopened;
            }
            if confidential
                && opens.is_none()
                && let Some(refusal) = confidential::unconfirmed(&err)
            {
                return refusal;
            }
            let detail = matches!(&err, ActionRefusal::SeenChanged { .. })
                || super::may_disclose(host, &call.actor, action_id);
            Refusal::from_action_host_error(&err)
                .unwrap_or_else(|| Refusal::from_kernel(err.refusal(), detail))
        })?;
    let refused = confidential::told_refused(result.as_ref());
    if let Some(purpose) = &opens {
        if refused {
            return Err(confidential::unopened());
        }
        confidential::record_opening(
            host,
            &mut cell,
            (&catalog, &retained.policy),
            &call,
            purpose,
        )?;
    }
    let Some(outcome) = result else {
        return Ok(None);
    };
    let closed = confidential
        || refused
        || matches!(&outcome, ActionOutcome::Replayed { .. })
            && confidential::stays_closed(cell.owner(), action_id, &call.idempotency_key)
                .unwrap_or(true);
    if closed && opens.is_none() {
        return Ok(Some(confidential::opaque_receipt(
            action_id,
            &call.idempotency_key,
            &outcome,
            key.as_slice(),
        )));
    }
    receipt(host, &cell, &retained, &call, outcome, key.as_slice()).map(Some)
}

fn checked<E: SqlEngine>(
    host: &DevHost<E>,
    cell: &mut ActionCell<E>,
    retained: &RetainedActions,
    call: &ActionCall<'_>,
) -> Result<Result<(), personal::Refused>, Refusal> {
    let model = cell.owner().model().clone();
    let authority = KernelAuthorizer(
        host.authorizer.as_ref(),
        host.scope(),
        Some(&retained.policy),
        None,
    );
    let detail = super::may_disclose(host, &call.actor, &call.action.action_id);
    Ok(cell
        .with_definitions_version(retained.version, |cell| {
            norn_kernel::action_commit::preflight_action(
                cell,
                &model.action_catalog(),
                call,
                &authority,
            )
        })
        .map_err(Refusal::host)?
        .map_err(|error| personal::Refused {
            by_an_earlier_call: matches!(error, ActionRefusal::IdempotencyConflict { .. }),
            refusal: Refusal::from_action_host_error(&error)
                .unwrap_or_else(|| Refusal::from_kernel(error.refusal(), detail)),
        }))
}

fn subjects<E: SqlEngine>(
    cell: &ActionCell<E>,
    action: &norn_ir::ActionRoot,
    ids: &BTreeMap<String, String>,
) -> Result<Vec<crate::seen::Subject>, Refusal> {
    let max_bytes = ResourceLimitProfile::norn_limits_v1()
        .slice
        .max_canonical_bytes;
    let mut keys = BTreeMap::<String, FactKey>::new();
    let mut found = Vec::new();
    let mut waiting = crate::actions::timers::existing_bindings(action);
    while !waiting.is_empty() {
        let before = waiting.len();
        let mut unresolved = Vec::new();
        for declared in waiting {
            let id = match (ids.get(&declared.binding), &declared.link) {
                (Some(id), _) => Some(id.clone()),
                (None, Some((from, link))) => match keys.get(from) {
                    Some(source) => cell
                        .read_link_targets(source, link, 1, max_bytes)
                        .map_err(Refusal::host)?
                        .and_then(|mut targets| targets.pop())
                        .map(|target| target.key.target.key),
                    None => None,
                },
                (None, None) => None,
            };
            let Some(key) = id
                .map(|id| FactKey::new(declared.object_type.as_str(), id))
                .filter(|key| norn_kernel::check_fact_key_identity::<()>(key).is_ok())
            else {
                unresolved.push(declared);
                continue;
            };
            found.push(crate::seen::Subject {
                binding: declared.binding.clone(),
                object_type: declared.object_type,
                id: key.key.clone(),
                written: declared.written,
            });
            keys.insert(declared.binding, key);
        }
        if unresolved.len() == before {
            return Err(Refusal::host("a record of the action is not resolved"));
        }
        waiting = unresolved;
    }
    Ok(found)
}

fn named_marks(
    action: &norn_ir::ActionRoot,
    ids: &BTreeMap<String, String>,
    given: BTreeMap<String, String>,
) -> Vec<crate::seen::GivenMark> {
    let bindings =
        crate::actions::timers::v2_contract(action).map_or_default(|contract| contract.bindings);
    given
        .into_iter()
        .map(|(binding, mark)| {
            let object_type = bindings
                .iter()
                .find(|declared| declared.name == binding)
                .map(|declared| declared.object_type.as_str().to_owned());
            crate::seen::GivenMark {
                record: object_type.zip(ids.get(&binding).cloned()),
                binding,
                mark,
            }
        })
        .collect()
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
    artifact: &'a RetainedAction,
    action: &'a norn_ir::ActionRoot,
    msg: ActionMsg,
    (actor, world): (String, World),
    now: u64,
) -> ActionCall<'a> {
    let turn = DecisionTurn {
        id: format!("{}/{}", action.action_id, msg.idempotency_key),
        now: LogicalTime::from_millis(now),
        world,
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
        seen: SeenRecords::NotGiven,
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

pub(super) fn authorizes<E: SqlEngine>(
    host: &DevHost<E>,
    subject: &str,
    msg: &ActionMsg,
    target: &FactKey,
) -> Result<bool, Refusal> {
    let _epoch = host.definition_read()?;
    let mut mount = host.hosted_v2.lock().map_err(Refusal::host)?;
    let cell = host.cell()?;
    let retained = installed(&mut mount, &cell, None)?;
    drop(mount);
    retained.check_authority(host)?;
    let Some(action) = retained.actions.get(&msg.action_id) else {
        return Ok(false);
    };
    let action = action.root()?;
    let Some(state) = unless_failed(cell.load(target))? else {
        return Ok(false);
    };
    let values = state.values;
    let scope = call_scope(host);
    let input = call_input(msg.ids.clone(), msg.input.clone());
    let authority = KernelAuthorizer(
        host.authorizer.as_ref(),
        host.scope(),
        Some(&retained.policy),
        None,
    );
    let verdict = authority.authorize(&ActionAuthzRequest {
        action,
        scope: &scope,
        actor: subject,
        input: &input,
        target,
        target_values: values.as_ref(),
    });
    Ok(verdict.is_ok())
}

pub(crate) fn allows_in_fork<E: SqlEngine>(
    host: &DevHost<E>,
    subject: &str,
    msg: &ActionMsg,
    target: &FactKey,
) -> Result<bool, Refusal> {
    let _epoch = host.definition_read()?;
    let mut mount = host.hosted_v2.lock().map_err(Refusal::host)?;
    let cell = host.cell()?;
    let retained = installed(&mut mount, &cell, None)?;
    drop(mount);
    retained.check_authority(host)?;
    let Some(action) = retained.actions.get(&msg.action_id) else {
        return Ok(true);
    };
    let action = action.root()?;
    let known = cell
        .owner()
        .read()
        .model()
        .has_type(target.object_type.as_str());
    let values = match (known, unless_failed(cell.load(target))?) {
        (true, None) => return Ok(false),
        (true, Some(state)) => state.values,
        (false, _) => None,
    };
    let scope = call_scope(host);
    let input = call_input(msg.ids.clone(), msg.input.clone());
    let authority = KernelAuthorizer(
        host.authorizer.as_ref(),
        host.scope(),
        Some(&retained.policy),
        None,
    );
    let request = ActionAuthzRequest {
        action,
        scope: &scope,
        actor: subject,
        input: &input,
        target,
        target_values: values.as_ref(),
    };
    Ok(!authority.refuses_caller(&request)
        && (values.is_none() || authority.authorize(&request).is_ok()))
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
