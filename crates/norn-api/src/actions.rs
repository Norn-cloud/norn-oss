//! HOST-ACTION-1: one governed action service shared by every transport.
//!
//! A transport hands over the raw request body, the explicit query scope, the
//! action identity from its path and the actor its trusted principal seam
//! verified; nothing else. The service bounds and decodes the body exactly,
//! authorizes the call through the host's server policy, admits the scope
//! against the physical cell, resolves the action from the verified retained
//! definitions and dispatches to the kernel's `commit_action`, which decides
//! current- and proposed-state authorization, laws, preconditions and
//! idempotency. The receipt it returns follows this rule: the raw receipt hash only
//! for a reader with whole-world Values, otherwise its keyed handle.
use crate::{
    authz::{AccessRequest, KernelAuthorizer, Operation, RefusalDetailRequest},
    host::DevHost,
    question_routes::{QuestionRuntime, handle_key, world_values},
    refusal::{Refusal, RefusalDiagnostic, codes},
};
use http::StatusCode;
use norn_cell::{MAIN_WORLD, Receipt, compute::lineage::keyed_receipt_handle, engine::SqlEngine};
use norn_ir::RuntimeValue;
use norn_kernel::{
    ACTION_CALL_TYPE, ActionCallRecord, ActionOutcome, LogicalTime, Prepared, Refusable,
    TypeCatalog,
};
use serde::{Deserialize, Serialize};
use utoipa::{IntoParams, ToSchema};

/// Longest accepted request body, in bytes: the kernel's 256 KiB caller-input
/// bound plus room for the envelope. A longer body refuses before it is parsed.
pub const MAX_ACTION_BODY_BYTES: usize = 260 * 1024;
/// Longest idempotency key, in characters.
pub const MAX_IDEMPOTENCY_KEY_CHARS: usize = 128;
/// Longest idempotency key, in UTF-8 bytes.
pub const MAX_IDEMPOTENCY_KEY_BYTES: usize = 256;

fn present_non_null<'de, D, T>(deserializer: D) -> Result<Option<T>, D::Error>
where
    D: serde::Deserializer<'de>,
    T: Deserialize<'de>,
{
    T::deserialize(deserializer).map(Some)
}

/// Optional provenance trace context attached to an action call and retained
/// on its committed receipt.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, ToSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct TraceContext {
    /// Opaque correlation identifier tying multi-step causes and effects
    /// together (1 to 256 UTF-8 bytes, no control characters or outer whitespace).
    #[schema(min_length = 1, max_length = 256)]
    pub trace_id: String,
    /// Optional reference to the goal, prompt, commitment, or decision that
    /// initiated the action (1 to 512 UTF-8 bytes, no control characters or
    /// outer whitespace).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schema(nullable = false, min_length = 1, max_length = 512)]
    pub intent_ref: Option<String>,
    /// Optional content-addressed SHA-256 digest (`sha256:<64 lower-case hex>`)
    /// of an off-ledger agent or user session transcript. Raw transcript text
    /// is never stored in the ledger.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schema(nullable = false, pattern = "^sha256:[0-9a-f]{64}$")]
    pub session_digest: Option<String>,
}

impl<'de> Deserialize<'de> for TraceContext {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        norn_ir::TraceContext::deserialize(deserializer).map(Self::from)
    }
}

impl TraceContext {
    /// Validate and convert this wire trace context to the canonical kernel
    /// [`norn_ir::TraceContext`].
    ///
    /// # Errors
    /// `request.invalid` (400) pointing to the malformed trace member.
    pub fn to_ir(&self) -> Result<norn_ir::TraceContext, Refusal> {
        let ir = norn_ir::TraceContext {
            trace_id: self.trace_id.clone(),
            intent_ref: self.intent_ref.clone(),
            session_digest: self
                .session_digest
                .as_ref()
                .map(|digest| norn_ir::function::Digest(digest.clone())),
        };
        ir.validate()
            .map_err(|error| invalid_at(error.pointer(), &error.to_string()))?;
        Ok(ir)
    }
}

impl From<norn_ir::TraceContext> for TraceContext {
    fn from(value: norn_ir::TraceContext) -> Self {
        Self {
            trace_id: value.trace_id,
            intent_ref: value.intent_ref,
            session_digest: value.session_digest.map(|digest| digest.0),
        }
    }
}

/// `POST /v1/actions/{actionId}`: one call. The actor never travels in the body.
#[derive(Debug, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ActionRequest {
    /// Exact business arguments. A field declared `nornType: decimal` travels
    /// as its exact decimal text (`"12.500"`, VAL-EXACT-1); a number token
    /// there refuses `action.invalid_input`. Other number tokens are decoded
    /// digit for digit.
    #[schema(schema_with = action_input_schema)]
    pub input: RuntimeValue,
    /// The caller's retry identity: 1 to 128 characters, at most 256 UTF-8 bytes.
    pub idempotency_key: String,
    /// Optional provenance trace context persisted on the committed receipt.
    #[serde(default, deserialize_with = "present_non_null")]
    #[schema(nullable = false)]
    pub trace: Option<TraceContext>,
}

/// Explicit scope and an optional definitions pin, from the query string.
#[derive(Debug, Default, Deserialize, IntoParams)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[into_params(parameter_in = Query, rename_all = "camelCase")]
pub struct ActionQuery {
    /// Organization, matched against physical scope.
    #[param(required = true, nullable = false)]
    pub org_id: Option<String>,
    /// Environment, matched against physical scope.
    #[param(required = true, nullable = false)]
    pub environment_id: Option<String>,
    /// The definitions version the caller read the action from. A different
    /// active version refuses `defs.stale` (409); absent calls the active one.
    #[param(nullable = false)]
    pub version: Option<u64>,
}

/// Whether this call committed now or replayed an earlier identical call.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum ActionCallOutcome {
    /// The call committed now.
    Committed,
    /// An identical earlier call committed; nothing new was written.
    Replayed,
}

/// The commit that carried the call.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct ActionCommit {
    /// The receipt hash for a reader with Values over the whole cell, else
    /// its keyed handle: the raw hash chains every earlier event.
    pub receipt_hash: String,
    /// The commit's ledger position.
    pub commit_seq: u64,
    /// The commit's logical time (Unix milliseconds).
    pub recorded_at_ms: u64,
}

/// A committed or replayed call: the target and the commit that wrote it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct ActionReceipt {
    /// Committed now, or replayed.
    pub outcome: ActionCallOutcome,
    /// The target's concrete object type.
    pub object_type: String,
    /// The target's id.
    pub object_id: String,
    /// The target's version as the original commit wrote it.
    pub version: u64,
    /// The original commit, the same on every replay.
    pub receipt: ActionCommit,
    /// Optional provenance trace context retained from the original call.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schema(nullable = false)]
    pub trace: Option<TraceContext>,
}

fn action_input_schema() -> utoipa::openapi::Ref {
    utoipa::openapi::Ref::from_schema_name("NornActionInput")
}

/// The one opaque action denial: the same document for a missing or
/// unverified actor, a denied policy, a foreign or missing scope and an
/// unknown action, so a refusal never tells an ungranted action from an
/// absent one.
#[must_use]
pub fn action_denied() -> Refusal {
    Refusal::new(
        StatusCode::FORBIDDEN,
        codes::AUTHZ_DENIED,
        "the action request is not authorized",
        "access to the requested action is denied",
    )
}

fn invalid_at(pointer: &str, message: &str) -> Refusal {
    let mut refusal = Refusal::invalid(message.to_owned());
    refusal.diagnostics = vec![RefusalDiagnostic::error(
        codes::INVALID_REQUEST,
        message,
        pointer,
    )];
    refusal
}

/// Bound and decode one request body exactly. Duplicate or unknown members,
/// a non-object input and a malformed key refuse; numbers keep their tokens.
/// # Errors
/// `request.too_large` (413) above [`MAX_ACTION_BODY_BYTES`], else
/// `request.invalid` (400) with a pointer into the body.
pub fn decode_action_request(body: &str) -> Result<ActionRequest, Refusal> {
    if body.len() > MAX_ACTION_BODY_BYTES {
        return Err(Refusal::new(
            StatusCode::PAYLOAD_TOO_LARGE,
            "request.too_large",
            "the request body exceeds the host bound",
            "an action call body is at most 260 KiB",
        ));
    }
    crate::principal_member::refuse_principal_member(body, Some("input"))?;
    let request: ActionRequest = serde_json::from_str(body).map_err(|error| {
        Refusal::invalid(format!("the request body is not an action call: {error}"))
    })?;
    if !matches!(request.input, RuntimeValue::Object(_)) {
        return Err(invalid_at("/input", "input must be a JSON object"));
    }
    let key = request.idempotency_key.as_str();
    if key.trim().is_empty()
        || key.chars().count() > MAX_IDEMPOTENCY_KEY_CHARS
        || key.len() > MAX_IDEMPOTENCY_KEY_BYTES
        || key.chars().any(char::is_control)
    {
        return Err(invalid_at(
            "/idempotencyKey",
            "idempotencyKey must be 1 to 128 printable characters and at most 256 bytes",
        ));
    }
    if let Some(trace) = &request.trace {
        trace.to_ir()?;
    }
    Ok(request)
}

/// What an action call answers: its receipt, or, for a call of an
/// approval-gated action (APPROVAL-1), the decision it waits on.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ActionAnswer {
    /// Committed now, or replayed (200).
    Receipt(ActionReceipt),
    /// Parked behind an approval; nothing was committed (202).
    Pending(crate::approvals::PendingAction),
}

/// Call one admitted action as the verified caller: it commits, or an
/// identical earlier call replays with its original receipt. While an
/// approval gates the action (APPROVAL-1), a call that would commit parks
/// instead, as one open decision, and answers 202 with it; a call that would
/// be refused is refused exactly as it would be ungated, and parks nothing.
/// # Errors
/// One opaque 403, decided before any storage read, for a missing or
/// unverified caller, a denied policy, a foreign scope or an unknown action;
/// the same opaque 403 for every visibility or permission refusal the kernel
/// decides (an invisible or absent target, a denied policy decision);
/// 409 `defs.stale` for a stale definitions pin; otherwise the kernel's typed
/// refusal, its detail disclosed only under an explicit diagnostic grant;
/// for a gated call whose decision was resolved, 409 `approval.rejected` or
/// 410 `approval.expired`. A refusal commits nothing.
#[utoipa::path(post, path = "/v1/actions/{actionId}", params(ActionQuery, ("actionId" = String, Path, description = "The admitted action identity.")), request_body = ActionRequest, responses((status = 200, description = "The call committed, or replayed an identical earlier call.", body = ActionReceipt), (status = 202, description = "An approval gates the action: the call waits for a person's decision, and nothing was committed.", body = crate::approvals::PendingAction), (status = 400, description = "The request was refused as invalid.", body = Refusal), (status = 403, description = "The request was refused: scope or authority denied.", body = Refusal), (status = 409, description = "The request was refused: a stale pin, a conflicting retry, or a rejected approval.", body = Refusal), (status = 410, description = "The approval the call waited on expired.", body = Refusal), (status = 413, description = "The request was refused: the body exceeds the host bound.", body = Refusal), (status = 422, description = "The request was refused: a law or precondition does not hold.", body = Refusal), (status = 429, description = "The request was refused: a declared limit was exceeded.", body = Refusal), (status = 500, description = "The request was refused: host failure.", body = Refusal), (status = 503, description = "The request was refused (`action.receipts_unconfigured`, retryable): the host keys no receipt handles, so no call can commit. Told only to a verified member calling an action the scope's policy governs; anyone else gets the 403.", body = Refusal)))]
pub fn call_action<E: SqlEngine>(
    host: &DevHost<E>,
    query: &ActionQuery,
    actor: Option<&str>,
    action_id: &str,
    request: &ActionRequest,
    disclosure: &dyn QuestionRuntime<E>,
    now: LogicalTime,
) -> Result<ActionAnswer, Refusal> {
    // S5a: a flow step's call key is the host's own identity for that step
    // attempt's call. A direct call never takes it, so it can neither park,
    // consume an approval nor commit a record a step would take as its
    // outcome.
    if crate::flow_driver::is_step_call_key(&request.idempotency_key) {
        return Err(step_key_reserved());
    }
    if crate::automation_definitions::is_automation_call_key(&request.idempotency_key) {
        return Err(automation_key_reserved());
    }
    // The transport's own verified principal for this request: the only one
    // that may consume an approval of its call (S2).
    let principal = actor.and_then(|actor| host.authorizer.verified_principal(actor));
    call_action_bound(
        host,
        &ActionCall {
            query,
            actor,
            principal: principal.as_ref(),
            attempt: None,
            step_pin: None,
            action_id,
            request,
            now,
            propose: false,
        },
        disclosure,
        None,
    )
}

/// S5a: a step's call key is reserved for the flow step attempt's own
/// dispatch of it.
fn step_key_reserved() -> Refusal {
    invalid_at(
        "/idempotencyKey",
        "idempotencyKey is reserved for a flow step's own call",
    )
}

/// AUTOMATION-KEY-1: an automation-owned call key is reserved for the
/// automation runtime's own dispatch.
fn automation_key_reserved() -> Refusal {
    invalid_at(
        "/idempotencyKey",
        "idempotencyKey is reserved for the automation runtime",
    )
}

pub(crate) use crate::step_pin::foreign_step_record;

/// S5a: `attempt`, when the trusted invocation names one, still waits on
/// exactly the call keyed `idempotency_key`.
fn require_making<E: SqlEngine>(
    store: &norn_cell::CellStore<E>,
    attempt: Option<&crate::approvals::StepAttempt>,
    idempotency_key: &str,
) -> Result<(), Refusal> {
    match attempt {
        Some(attempt) if !crate::flow_driver::attempt_makes(store, attempt, idempotency_key)? => {
            Err(crate::approvals::attempt_ended())
        }
        _making_or_direct => Ok(()),
    }
}

/// S5a: the step-key namespace is fenced at bound dispatch, under the
/// caller's hold: a call under a step's call key runs only for the trusted
/// invocation of the step attempt that makes it now. A direct call held
/// under such a key before the fence (its approval's dispatch) never runs,
/// and that refusal is recorded for its approval.
fn fence_step_key<E: SqlEngine>(
    cell: &mut crate::host::ActionCell<E>,
    idempotency_key: &str,
    attempt: Option<&crate::approvals::StepAttempt>,
    approval: Option<&str>,
) -> Result<(), Refusal> {
    if crate::automation_definitions::is_automation_call_key(idempotency_key) {
        return Err(crate::approvals::refused_under(
            cell,
            approval,
            automation_key_reserved(),
        ));
    }
    if !crate::flow_driver::is_step_call_key(idempotency_key) {
        return Ok(());
    }
    let refused = match attempt {
        None => step_key_reserved(),
        Some(_making) => match require_making(cell.store(), attempt, idempotency_key) {
            Ok(()) => return Ok(()),
            Err(refusal) => refusal,
        },
    };
    Err(crate::approvals::refused_under(cell, approval, refused))
}

/// One action call, as [`call_action`] takes it.
pub(crate) struct ActionCall<'a> {
    pub(crate) query: &'a ActionQuery,
    /// The subject the call runs as.
    pub(crate) actor: Option<&'a str>,
    /// S2: the authenticated principal of the request making the call, kept
    /// apart from `actor`: an approval of the call is consumed only when it
    /// is the parked requester. `None` for a call run under recorded
    /// authority (a run's starter), which never consumes an approval.
    pub(crate) principal: Option<&'a norn_cell::flow_run::RunStarter>,
    /// S5a: the flow step attempt making the call, carried only by the
    /// trusted invocations that run a step's call (the flow's dispatch, and
    /// an approval's dispatch of the call it holds), never derived from the
    /// idempotency key. `None` for a direct call.
    pub(crate) attempt: Option<&'a crate::approvals::StepAttempt>,
    /// STEP-PIN-1 (D2): target-definition pin for parked `norn.action@1` flow steps.
    pub(crate) step_pin: Option<&'a crate::step_pin::StepActionPin>,
    pub(crate) action_id: &'a str,
    pub(crate) request: &'a ActionRequest,
    pub(crate) now: LogicalTime,
    pub(crate) propose: bool,
}

/// [`call_action`], for an approved call when `approved` (the approved
/// parked command's id) is given: inside the same definitions epoch and cell
/// hold as the dispatch, before anything writes, the call must park as
/// exactly that command under the gate and the action as defined now, else
/// it is refused `approval.definition_changed` and nothing is written
/// (APPROVAL-REVISION-1). A refusal that decides an approved call is
/// recorded as final (APPROVAL-RECOVERY-1). S5a: a call under a step's
/// call key runs only for the trusted dispatch of the step attempt that
/// makes it, and answers only with a record that attempt's own dispatch
/// committed.
pub(crate) fn call_action_bound<E: SqlEngine>(
    host: &DevHost<E>,
    invocation: &ActionCall<'_>,
    disclosure: &dyn QuestionRuntime<E>,
    approved: Option<&str>,
) -> Result<ActionAnswer, Refusal> {
    let ActionCall {
        query,
        actor,
        principal,
        attempt,
        step_pin,
        action_id,
        request,
        now,
        propose,
    } = *invocation;
    let actor = actor
        .filter(|actor| !actor.trim().is_empty())
        .ok_or_else(action_denied)?;
    let _epoch = authorize_action_call(host, query, actor, action_id)?;
    let key = handle_key(disclosure)?;
    let RuntimeValue::Object(input) = &request.input else {
        return Err(invalid_at("/input", "input must be a JSON object"));
    };
    let trace = request
        .trace
        .as_ref()
        .map(TraceContext::to_ir)
        .transpose()?;
    let mut cell = host.cell()?;
    let ((installed_version, installed_receipt), admitted) = host
        .retained(&cell.store().read())?
        .ok_or_else(action_denied)?;
    let authority_moved = host
        .authorizer
        .authority_identity()
        .is_some_and(|(version, receipt)| {
            version != installed_version || receipt != installed_receipt
        })
        || host
            .authorizer
            .authority_version()
            .is_some_and(|version| version != installed_version);
    if authority_moved {
        return Err(stale_pin(&mut cell, approved, principal, attempt)?);
    }
    let active_pin = step_pin.filter(|_| approved.is_none());
    let (artifact, action) = crate::step_pin::resolve_step_action(
        host,
        &cell,
        installed_version,
        &admitted,
        action_id,
        active_pin,
    )?
    .ok_or_else(action_denied)?;
    if query.version.is_some_and(|pin| pin != installed_version) {
        return Err(stale_pin(&mut cell, approved, principal, attempt)?);
    }
    let model = cell.store().model().clone();
    let (catalog, action_digest) = crate::step_pin::prepare_verified_catalog(
        host,
        &cell,
        installed_version,
        &model,
        &admitted,
        artifact,
        action,
        active_pin,
    )?;
    let now = turn_clock(&mut cell, now)?;
    let kernel_call = crate::step_pin::build_kernel_call(
        host,
        &cell,
        artifact,
        action,
        actor,
        input,
        &request.idempotency_key,
        now,
        trace,
    );
    let outcome = fenced_gate_and_commit(
        host,
        &mut cell,
        installed_version,
        &catalog,
        &kernel_call,
        &Admitted {
            action_digest,
            approved,
            principal,
            attempt,
            definitions_version: query.version,
            propose,
        },
    )?;
    let outcome = match outcome {
        Ok(outcome) => outcome,
        Err(pending) => return Ok(ActionAnswer::Pending(pending)),
    };
    crate::step_pin::require_owned(cell.store(), action_id, &request.idempotency_key, attempt)?;
    let store = cell.store();
    let raw_hash = world_values(host, disclosure, store, actor);
    caller_receipt(store, action_id, request, outcome, raw_hash, key).map(ActionAnswer::Receipt)
}

/// The gate and the commit of one call, fenced at the definitions `version`
/// that supplied its authority: every commit in it, retries included,
/// rechecks that version inside its write transaction.
fn fenced_gate_and_commit<E: SqlEngine>(
    host: &DevHost<E>,
    cell: &mut crate::host::ActionCell<E>,
    version: u64,
    catalog: &TypeCatalog<'_>,
    kernel_call: &norn_kernel::ActionCall<'_>,
    admitted: &Admitted<'_>,
) -> Result<Result<ActionOutcome, crate::approvals::PendingAction>, Refusal> {
    cell.with_definitions_version(version, |cell| {
        match through_gate(host, cell, catalog, kernel_call, admitted)? {
            Gated::Pending(pending) => Ok(Err(pending)),
            Gated::Replayed(outcome) => Ok(Ok(*outcome)),
            Gated::Commit(approval) => commit_call(
                host,
                cell,
                catalog,
                kernel_call,
                approval.as_deref(),
                admitted.attempt,
            )
            .map(Ok),
        }
    })
    .map_err(Refusal::host)?
}

fn authorize_action_call<'a, E: SqlEngine>(
    host: &'a DevHost<E>,
    query: &ActionQuery,
    actor: &str,
    action_id: &str,
) -> Result<std::sync::RwLockReadGuard<'a, ()>, Refusal> {
    let epoch = host.definition_read();
    let authorized = host.authorizer.authorize(&AccessRequest {
        scope: host.scope(),
        actor: Some(actor),
        operation: Operation::CallAction(action_id.to_owned()),
    });
    let scoped = host
        .scope()
        .admit(query.org_id.as_deref(), query.environment_id.as_deref());
    if authorized.is_err() || scoped.is_err() {
        return Err(action_denied());
    }
    epoch
}

/// Commit a call past its gate, as the caller gets it: under an approval,
/// the commit names the approval it consumes in its own transaction,
/// and a refusal that decides the approved call is recorded. A step
/// attempt's call names that attempt as its owner the same way.
fn commit_call<E: SqlEngine>(
    host: &DevHost<E>,
    cell: &mut crate::host::ActionCell<E>,
    catalog: &TypeCatalog<'_>,
    kernel_call: &norn_kernel::ActionCall<'_>,
    approval: Option<&str>,
    attempt: Option<&crate::approvals::StepAttempt>,
) -> Result<ActionOutcome, Refusal> {
    let kernel_call = &norn_kernel::ActionCall {
        approved_intent: approval
            .map(|decision| crate::approvals::approved_intent(cell, decision))
            .transpose()?,
        ..kernel_call.clone()
    };
    let kernel_authorizer = KernelAuthorizer(host.authorizer.as_ref());
    let commit = |cell: &mut crate::host::ActionCell<E>| {
        norn_kernel::commit_action(cell, catalog, kernel_call, &kernel_authorizer).map_err(
            |error| {
                kernel_refusal(
                    host,
                    &kernel_call.actor,
                    &kernel_call.action.action_id,
                    &error,
                )
            },
        )
    };
    let mut events = Vec::new();
    if let Some(decision) = approval {
        events.push(
            norn_cell::decision_ledger::ApprovalConsumed {
                decision_id: decision.to_owned(),
            }
            .event()
            .map_err(Refusal::host)?,
        );
    }
    if let Some(attempt) = attempt {
        events.push(
            norn_cell::decision_ledger::StepCallOwner {
                run_id: attempt.run_id.clone(),
                command_id: attempt.command.clone(),
                generation: attempt.generation,
            }
            .event()
            .map_err(Refusal::host)?,
        );
    }
    let committed = if events.is_empty() {
        commit(cell)
    } else {
        cell.attributed(events, commit)
    };
    committed.map_err(|refusal| crate::approvals::refused_under(cell, approval, refusal))
}

/// `defs.stale`: the call pins a definitions version that is no longer
/// active. APPROVAL-PIN-1: an approved call pinned to another catalog never
/// runs under its approval, and that refusal is recorded for it.
fn stale_pin<E: SqlEngine>(
    cell: &mut crate::host::ActionCell<E>,
    approved: Option<&str>,
    principal: Option<&norn_cell::flow_run::RunStarter>,
    attempt: Option<&crate::approvals::StepAttempt>,
) -> Result<Refusal, Refusal> {
    let stale = if attempt.is_some() {
        crate::step_pin::pin_mismatch()
    } else {
        Refusal::new(
            StatusCode::CONFLICT,
            "defs.stale",
            "the definitions changed; refresh the action catalog",
            "the call pins a definitions version that is no longer active",
        )
    };
    let approval = approved
        .map(|command| crate::decisions::decision_id(command, 1))
        .transpose()?;
    // S2: only the requester's own request decides its approved call.
    if let Some(decision) = &approval {
        crate::approvals::require_requester(cell, decision, principal, attempt)?;
    }
    Ok(crate::approvals::refused_under(
        cell,
        approval.as_deref(),
        stale,
    ))
}

/// The caller's view of a kernel refusal. Visibility and permission refusals
/// are the one opaque action document: the kernel decides them per target, so
/// a typed 404 or 403 would tell a known action from an unknown one. Laws,
/// preconditions, conflicts, invalid input and limits stay typed.
fn kernel_refusal<E: SqlEngine>(
    host: &DevHost<E>,
    actor: &str,
    action_id: &str,
    error: &norn_kernel::ActionRefusal<norn_cell::CellError>,
) -> Refusal {
    if let Some(host_refusal) = Refusal::from_action_host_error(error) {
        return host_refusal;
    }
    let refusal = error.refusal();
    if matches!(
        refusal.category,
        norn_kernel::RefusalCategory::Visibility | norn_kernel::RefusalCategory::Permission
    ) {
        return action_denied();
    }
    let internal = refusal.category == norn_kernel::RefusalCategory::Internal;
    let projected = crate::refusal_disclosure::project_refusal(
        host.authorizer.as_ref(),
        &RefusalDetailRequest {
            scope: host.scope(),
            actor,
            action_id,
        },
        refusal,
    );
    // INCIDENT-1: the kernel keeps only its fixed internal message; the
    // operator's log gets the host error's whole source chain.
    if internal {
        projected.with_cause(crate::refusal::error_chain(error))
    } else {
        projected
    }
}

/// What the gate weighs besides the kernel call: the action's digest, the
/// approved command an approver's dispatch runs, the request's
/// authenticated principal, the trusted step attempt making the call
/// and the call's definitions pin.
struct Admitted<'a> {
    action_digest: String,
    approved: Option<&'a str>,
    principal: Option<&'a norn_cell::flow_run::RunStarter>,
    attempt: Option<&'a crate::approvals::StepAttempt>,
    definitions_version: Option<u64>,
    propose: bool,
}

/// What an approval gate (APPROVAL-1) does with a call.
enum Gated {
    /// No gate, or a decider approved exactly this call: commit it, under
    /// the approving decision when one approved it.
    Commit(Option<String>),
    /// An identical earlier call committed: its replay.
    Replayed(Box<ActionOutcome>),
    /// It parked, or waits on the decision it parked as.
    Pending(crate::approvals::PendingAction),
}

/// APPROVAL-1: while an approval gates the action, the kernel's whole
/// pipeline decides the call for its caller against a host that stops at the
/// commit point. A call that reaches it parks, unless a decider already
/// approved exactly this call; a refusal is the ungated one, and parks
/// nothing. APPROVAL-RECOVERY-1: an approved call whose refusal is recorded
/// gets that refusal and is never decided again; a refusal that decides it
/// now is recorded, under this same cell hold. S2: an approval is consumed
/// only by its parked requester's authenticated principal, compared under
/// this hold before anything is recorded or committed.
fn through_gate<E: SqlEngine>(
    host: &DevHost<E>,
    cell: &mut crate::host::ActionCell<E>,
    catalog: &TypeCatalog<'_>,
    kernel_call: &norn_kernel::ActionCall<'_>,
    admitted: &Admitted<'_>,
) -> Result<Gated, Refusal> {
    let Admitted {
        ref action_digest,
        approved,
        principal,
        attempt,
        definitions_version,
        propose,
    } = *admitted;
    let action_id = kernel_call.action.action_id.as_str();
    let gate = crate::approvals::gate(cell, action_id)?;
    let command = gate
        .as_ref()
        .map(|gate| {
            crate::approvals::call_command_id(
                gate,
                &crate::approvals::CallParts {
                    action: action_id,
                    action_digest,
                    idempotency_key: &kernel_call.idempotency_key,
                    requester: &kernel_call.actor,
                    input: &kernel_call.input,
                    definitions_version,
                    trace: kernel_call.trace.as_ref(),
                },
            )
        })
        .transpose()?;
    let approval = approval_of(cell, approved, command.as_deref(), principal, attempt)?;
    if let Some(decision) = &approval
        && let Some(refused) = crate::approvals::recorded_refusal(cell, decision)?
    {
        return Err(refused);
    }
    if let Some(decision) = &approval
        && !crate::approvals::attempt_live(cell, decision)?
    {
        return Err(crate::approvals::refuse(
            cell,
            decision,
            crate::approvals::attempt_ended(),
        )?);
    }
    let key = &kernel_call.idempotency_key;
    fence_step_key(cell, key, attempt, approval.as_deref())?;
    let Some(gate) = gate else {
        if propose {
            return Err(crate::scenarios::approval_required());
        }
        return Ok(Gated::Commit(None));
    };
    let prepared = norn_kernel::prepare_action_intent(
        &*cell,
        catalog,
        kernel_call,
        &KernelAuthorizer(host.authorizer.as_ref()),
    );
    match prepared {
        Ok(Prepared::Replayed(replayed)) => Ok(Gated::Replayed(replayed)),
        Ok(Prepared::Commit(intent))
            if !crate::approvals::applies(&gate, &intent.writes, |object_type, property| {
                crate::approvals::semantics_in(cell.store().model(), object_type, property)
            }) =>
        {
            if propose {
                return Err(crate::scenarios::approval_required());
            }
            Ok(Gated::Commit(approval))
        }
        Ok(Prepared::Commit(intent)) => {
            refuse_clock_approval(host, cell, kernel_call, action_id, approval.as_deref())?;
            if approval.is_some() {
                if propose {
                    return Err(crate::scenarios::approval_required());
                }
                return Ok(Gated::Commit(approval));
            }
            let parked = parked_call(host, cell, kernel_call, admitted, intent.digest)?;
            let timing = (kernel_call.turn.now, !propose);
            match crate::approvals::hold(cell, &gate, &parked, timing)? {
                crate::approvals::Held::Pending(pending) => Ok(Gated::Pending(pending)),
                crate::approvals::Held::Approved if propose => {
                    Err(crate::scenarios::approval_required())
                }
                crate::approvals::Held::Approved => Ok(Gated::Commit(None)),
            }
        }
        Err(error) => {
            let refusal = kernel_refusal(host, &kernel_call.actor, action_id, &error);
            Err(crate::approvals::refused_under(
                cell,
                approval.as_deref(),
                refusal,
            ))
        }
    }
}

/// ACTION-CLOCK-1 / APPROVAL-1: once a gate actually applies (after any
/// conditional `when` exclusion), refuse parking or releasing a `clock`-deriving
/// action whose prepared intent digest would invalidate as the clock advances.
fn refuse_clock_approval<E: SqlEngine>(
    host: &DevHost<E>,
    cell: &mut crate::host::ActionCell<E>,
    kernel_call: &norn_kernel::ActionCall<'_>,
    action_id: &str,
    approval: Option<&str>,
) -> Result<(), Refusal> {
    if !norn_kernel::action_reads_clock(kernel_call.action) {
        return Ok(());
    }
    let error = norn_kernel::ActionRefusal::<norn_cell::CellError>::UnsupportedEffect {
        action_id: kernel_call.action.action_id.clone(),
    };
    let refusal = kernel_refusal(host, &kernel_call.actor, action_id, &error);
    Err(crate::approvals::refused_under(cell, approval, refusal))
}

/// The call `kernel_call` parks as, past its gate: its requester's verified
/// principal, which must name the accountable person an approval needs to be
/// independent of, and `intent_digest`, the digest of the commit it
/// would make, which its approval is granted for (APPROVAL-INTENT-1).
fn parked_call<E: SqlEngine>(
    host: &DevHost<E>,
    cell: &crate::host::ActionCell<E>,
    kernel_call: &norn_kernel::ActionCall<'_>,
    admitted: &Admitted<'_>,
    intent_digest: String,
) -> Result<crate::approvals::ParkedCall, Refusal> {
    let requester = host
        .authorizer
        .verified_principal(&kernel_call.actor)
        .filter(|requester| requester.verified_accountable_person().is_some())
        .ok_or_else(action_denied)?;
    // S5a: a call parks for a step attempt only while that attempt
    // still waits on exactly this call, judged under this hold.
    require_making(cell.store(), admitted.attempt, &kernel_call.idempotency_key)?;
    Ok(crate::approvals::ParkedCall {
        action: kernel_call.action.action_id.clone(),
        input: kernel_call.input.clone(),
        idempotency_key: kernel_call.idempotency_key.clone(),
        requester,
        action_digest: admitted.action_digest.clone(),
        definitions_version: admitted.definitions_version,
        // S6b: the step attempt making this call, recorded now.
        attempt: admitted.attempt.cloned(),
        trace: kernel_call.trace.clone(),
        intent_digest: Some(intent_digest),
    })
}

/// The approval a call runs under, if one does: the approver's dispatch's
/// own (`approved`), or the approval of exactly this call's parked command.
/// S2: consumed only by its parked requester's authenticated principal;
/// S5a: and only by the invocation it was parked for (its step attempt, or
/// none for a direct call).
/// APPROVAL-REVISION-1: an approver's try is fenced here, under the epoch
/// and the cell the dispatch holds, before anything parks or writes.
fn approval_of<E: SqlEngine>(
    cell: &mut crate::host::ActionCell<E>,
    approved: Option<&str>,
    command: Option<&str>,
    principal: Option<&norn_cell::flow_run::RunStarter>,
    attempt: Option<&crate::approvals::StepAttempt>,
) -> Result<Option<String>, Refusal> {
    let approval = match (approved, command) {
        (Some(approved), _command) => Some(crate::decisions::decision_id(approved, 1)?),
        (None, Some(command)) => crate::approvals::approving_decision(cell, command)?,
        (None, None) => None,
    };
    if let Some(decision) = &approval {
        crate::approvals::require_requester(cell, decision, principal, attempt)?;
    }
    if let (Some(approved), Some(decision)) = (approved, &approval)
        && command != Some(approved)
    {
        return Err(crate::approvals::refuse(
            cell,
            decision,
            crate::approvals::definition_changed(),
        )?);
    }
    Ok(approval)
}

/// The kernel turn's time: the cell clock after advancing it to `now` and the
/// stored floor. It is the clock the receipt records, so a naming series and
/// the receipt agree even after a refused call moved the cell clock past `now`
/// without moving the floor.
pub(crate) fn turn_clock<E: SqlEngine>(
    cell: &mut crate::host::ActionCell<E>,
    now: LogicalTime,
) -> Result<LogicalTime, Refusal> {
    let floor = cell.store().read().clock_floor().map_err(Refusal::host)?;
    cell.advance_to(now.max(LogicalTime::from_millis(floor)));
    Ok(cell.now())
}

/// The caller's view of `outcome`: the receipt it committed or replayed,
/// its hash raw only when `raw_hash` (whole-world Values), else keyed.
fn caller_receipt<E: SqlEngine>(
    store: &norn_cell::CellStore<E>,
    action_id: &str,
    request: &ActionRequest,
    outcome: ActionOutcome,
    raw_hash: bool,
    key: &[u8],
) -> Result<ActionReceipt, Refusal> {
    let (outcome, record, receipt, version) = match outcome {
        ActionOutcome::Committed {
            receipt,
            record,
            target_version,
        } => {
            let receipt = store
                .read()
                .receipt_at(receipt.seq.0)
                .map_err(Refusal::host)?
                .ok_or_else(|| Refusal::host("the committed receipt is missing"))?;
            (
                ActionCallOutcome::Committed,
                record,
                receipt,
                target_version.0,
            )
        }
        ActionOutcome::Replayed { record } => {
            let receipt = original_receipt(store, action_id, &request.idempotency_key)?;
            let version = crate::action_admission::target_version(store, &receipt, &record)?;
            (ActionCallOutcome::Replayed, record, receipt, version)
        }
    };
    let receipt_hash = if raw_hash {
        receipt.hash.clone()
    } else {
        keyed_receipt_handle(key, &receipt.hash)
    };
    Ok(ActionReceipt {
        outcome,
        object_type: record.object.object_type.as_str().to_owned(),
        object_id: record.object.key,
        version,
        receipt: ActionCommit {
            receipt_hash,
            commit_seq: receipt.body.commit_seq,
            recorded_at_ms: receipt.body.logical_time,
        },
        trace: record.trace.map(TraceContext::from),
    })
}

/// S6c: the commit that wrote the idempotency record of `action_id`'s call
/// keyed `idempotency_key`.
///
/// # Errors
/// A host failure: the record or its receipt is missing.
pub(crate) fn record_commit_seq<E: SqlEngine>(
    store: &norn_cell::CellStore<E>,
    action_id: &str,
    idempotency_key: &str,
) -> Result<u64, Refusal> {
    Ok(original_receipt(store, action_id, idempotency_key)?
        .body
        .commit_seq)
}

/// The target `record`'s call wrote and its version as committed (APPROVAL-RECOVERY-1).
/// # Errors
/// A host failure.
pub(crate) fn recorded_target<E: SqlEngine>(
    store: &norn_cell::CellStore<E>,
    record: &ActionCallRecord,
    idempotency_key: &str,
) -> Result<(String, String, u64), Refusal> {
    let receipt = original_receipt(store, &record.action_id, idempotency_key)?;
    let version = crate::action_admission::target_version(store, &receipt, record)?;
    Ok((
        record.object.object_type.as_str().to_owned(),
        record.object.key.clone(),
        version,
    ))
}

fn original_receipt<E: SqlEngine>(
    store: &norn_cell::CellStore<E>,
    action_id: &str,
    idempotency_key: &str,
) -> Result<Receipt, Refusal> {
    let record_key = format!("{action_id}/{idempotency_key}");
    let read = store.read();
    let version = read
        .version(MAIN_WORLD, ACTION_CALL_TYPE, &record_key)
        .map_err(Refusal::host)?;
    read.receipt_for_fact_version(MAIN_WORLD, ACTION_CALL_TYPE, &record_key, version)
        .map_err(Refusal::host)
}

#[cfg(all(test, not(target_arch = "wasm32")))]
#[path = "actions_tests.rs"]
mod tests;
