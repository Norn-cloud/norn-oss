#![doc = " RECEIPT-STORE-1 and the durable host's side of RECEIPT-CONSUME-1 (Core 07)."]

use norn_ir::RuntimeValue as Value;
use norn_ir::canonical::CanonicalJsonError;
use norn_ir::function::{
    Digest, FreshnessMode, FunctionInvocation, FunctionReceipt, MemberPin, PredicatePin,
};
use norn_kernel::cell_host::JsonObject;
use norn_kernel::connector_function::{
    CONNECTOR_COMMAND_PAYLOAD_TYPE, derive_invocation, parse_pinned_binding,
};
use norn_kernel::receipt_binding::{
    AcceptedReceiptStore, ReceiptBinding, ReceiptBindingError, ReceiptReference, ReceiptResolution,
    bind_receipt,
};
use norn_kernel::result_reconciliation::{
    Acceptance, Classification, CommandState, Completion, DispatchedCommand, InvalidReceipt,
    ReceiptValidator, ReconcileContext, ReconcileError, ReconcilePolicy, Reconciliation,
    RefusalReason, ResultAuthorizer, ResultAuthzRequest, ResultChecks, StateView, reconcile,
};
use norn_kernel::{
    CellCommit, CommandId, CommitError, Consumed, FactExpectation, FactKey, FactVersion,
    Generation, LogicalTime,
};
use serde::{Deserialize, Serialize};

use crate::engine::{SqlEngine, params};
use crate::error::CellError;
use crate::host::SqliteCell;
use crate::read::{HostReader, PendingCommand};
use crate::store::{CommitBatch, Consumption, FactWriteRow, HostStore, MAIN_WORLD};
use crate::system::OUTBOX;

pub const FUNCTION_COMMAND_TYPE: &str = norn_kernel::FUNCTION_COMMAND_TYPE;
pub const FUNCTION_PAYLOAD_TYPE: &str = "norn.function/v1";
const TABLE: &str = "_norn_function_receipt";

pub(crate) const DDL: [&str; 1] = [r#"CREATE TABLE IF NOT EXISTS "_norn_function_receipt" (
  "reference" TEXT NOT NULL PRIMARY KEY, "scope" TEXT NOT NULL, "world" TEXT NOT NULL,
  "command_id" TEXT NOT NULL, "generation" INTEGER NOT NULL, "retained_at" INTEGER NOT NULL, "body" TEXT NOT NULL
)"#];

#[must_use]
pub(crate) fn is_function_dispatch_command(command: &Value) -> bool {
    let Some(payload) = command.get("payload").and_then(Value::as_object) else {
        return false;
    };
    match payload.get("type").and_then(Value::as_str) {
        Some(FUNCTION_PAYLOAD_TYPE) => true,
        Some(CONNECTOR_COMMAND_PAYLOAD_TYPE) => {
            matches!(parse_pinned_binding(payload), Ok(Some(_)))
        }
        Some(_) | None => false,
    }
}

pub(crate) fn collect_dispatch_lineage(
    command: &Value,
    writes: &[norn_kernel::FactWrite],
    reads: &mut Vec<FactExpectation>,
    events: &mut Vec<u64>,
) {
    let Some(payload) = command.get("payload").and_then(Value::as_object) else {
        return;
    };
    let dep = match payload.get("type").and_then(Value::as_str) {
        Some(FUNCTION_PAYLOAD_TYPE) => match payload
            .get("invocation")
            .and_then(|v| norn_ir::runtime::decode::<FunctionInvocation>(v).ok())
        {
            Some(inv) => inv.dependency,
            None => return events.push(0),
        },
        Some(CONNECTOR_COMMAND_PAYLOAD_TYPE) if payload.contains_key("functionBinding") => {
            match parse_pinned_binding(payload) {
                Ok(Some(b)) => b.dependency,
                Ok(None) | Err(_) => return events.push(0),
            }
        }
        Some(_) | None => return,
    };
    let mut pins = dep.facts;
    for pred in dep.predicates {
        pins.extend(
            pred.members
                .into_iter()
                .map(|m| norn_ir::function::FactPin {
                    object_type: pred.object_type.clone(),
                    key: m.key,
                    version: m.version,
                }),
        );
    }
    if !dep.collections.is_empty() {
        events.push(0);
    }
    let write_versions: std::collections::BTreeMap<&FactKey, FactVersion> =
        writes.iter().map(|w| (&w.key, w.expected)).collect();
    reads.extend(pins.into_iter().map(|pin| {
        let key = FactKey::new(pin.object_type, pin.key);
        let expected = write_versions
            .get(&key)
            .copied()
            .filter(|exp| exp.0.checked_add(1) == Some(pin.version))
            .unwrap_or(FactVersion(pin.version));
        FactExpectation { key, expected }
    }));
}

#[derive(Debug, thiserror::Error)]
pub enum ReceiptIntakeError {
    #[error("receipt.intake_unsupported")]
    Unsupported,
    #[error("receipt.intake_dispatch_mismatch")]
    DispatchMismatch,
    #[error("receipt.intake_not_pending")]
    NotPending,
    #[error("receipt.intake_no_command_state")]
    NoCommandState,
    #[error("receipt.intake_refused: {classification:?} {reason:?}")]
    Refused {
        classification: Classification,
        reason: RefusalReason,
    },
    #[error("receipt store: {0}")]
    Store(Box<CellError>),
}

impl From<CellError> for ReceiptIntakeError {
    fn from(error: CellError) -> Self {
        Self::Store(Box::new(error))
    }
}

pub type ResultAuthority = Box<dyn ResultAuthorizer + Send>;

#[derive(Default)]
pub(crate) struct ReceiptHost {
    authorizer: Option<ResultAuthority>,
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Retained {
    receipt: FunctionReceipt,
    dispatched: DispatchedCommand,
}

impl<E, C, I, S: SqlEngine> SqliteCell<E, C, I, S> {
    pub fn set_result_authorizer(&mut self, authorizer: Option<ResultAuthority>) {
        self.receipts.authorizer = authorizer;
    }

    #[doc = " RECEIPT-STORE-1: reconcile an authenticated completion of a pending command."]
    pub fn retain_function_receipt<A: ResultAuthorizer + ?Sized, R: ReceiptValidator + ?Sized>(
        &mut self,
        dispatched: &DispatchedCommand,
        completion: &Completion<'_>,
        checks: &ResultChecks<'_, A, R>,
    ) -> Result<Digest, ReceiptIntakeError> {
        retain(
            self.owner(),
            &self.scope,
            self.now(),
            dispatched,
            completion,
            checks,
        )
    }
}

enum ReconcilePending<T> {
    Accepted(T),
    NotPending,
    DispatchMismatch,
    NoCommandState,
    Refused(Classification, RefusalReason),
}

struct ReconcileOutput {
    acceptance: Acceptance,
    state_version: FactVersion,
    receiving_action: Option<String>,
}

fn reconcile_pending<S, A, R>(
    reader: &HostReader<'_, S>,
    scope: &str,
    now: LogicalTime,
    dispatched: &DispatchedCommand,
    completion: &Completion<'_>,
    checks: &ResultChecks<'_, A, R>,
) -> Result<ReconcilePending<ReconcileOutput>, CellError>
where
    S: SqlEngine,
    A: ResultAuthorizer + ?Sized,
    R: ReceiptValidator + ?Sized,
{
    let Some(pending) = reader.pending_result(&completion.command.0, completion.generation.0)?
    else {
        return Ok(ReconcilePending::NotPending);
    };
    let Some(receiving_action) = delivers(&pending, completion.receipt, dispatched) else {
        return Ok(ReconcilePending::DispatchMismatch);
    };
    let Some((state, state_version)) = command_state(reader, &completion.command.0)? else {
        return Ok(ReconcilePending::NoCommandState);
    };
    let ctx = ReconcileContext {
        tenant: scope,
        world: MAIN_WORLD,
        now,
        policy: ReconcilePolicy::DEFAULT,
    };
    match reconcile(&ctx, dispatched, &state, completion, checks, &View(reader)) {
        Ok(Reconciliation::Accepted(acceptance)) => {
            Ok(ReconcilePending::Accepted(ReconcileOutput {
                acceptance,
                state_version,
                receiving_action,
            }))
        }
        Ok(Reconciliation::Refused(r)) => Ok(ReconcilePending::Refused(r.classification, r.reason)),
        Err(ReconcileError::View(e)) => Err(e),
        Err(ReconcileError::Canonical(e)) => Err(CellError::from(e)),
    }
}

fn retain<S, A, R>(
    store: &HostStore<S>,
    scope: &str,
    now: LogicalTime,
    dispatched: &DispatchedCommand,
    completion: &Completion<'_>,
    checks: &ResultChecks<'_, A, R>,
) -> Result<Digest, ReceiptIntakeError>
where
    S: SqlEngine,
    A: ResultAuthorizer + ?Sized,
    R: ReceiptValidator + ?Sized,
{
    let inv = &dispatched.invocation;
    if store.fork_pin().is_some()
        || !inv.dependency.predicates.is_empty()
        || !inv.dependency.collections.is_empty()
        || inv.freshness == FreshnessMode::DestinationCas
    {
        return Err(ReceiptIntakeError::Unsupported);
    }
    if !repins(dispatched).map_err(CellError::from)? {
        return Err(ReceiptIntakeError::DispatchMismatch);
    }
    let reference = completion
        .receipt
        .content_digest()
        .map_err(CellError::from)?;
    let generation = i64::try_from(dispatched.generation().0)
        .map_err(|_overflow| CellError::OutOfRange("generation"))?;
    let outcome = store.write_tx(|| {
        let reader = store.read();
        let now = now.max(LogicalTime::from_millis(reader.clock_floor()?));
        let retained_at = i64::try_from(now.as_millis())
            .map_err(|_overflow| CellError::OutOfRange("retained_at"))?;
        match reconcile_pending(&reader, scope, now, dispatched, completion, checks)? {
            ReconcilePending::Accepted(_) => {}
            ReconcilePending::NotPending => return Ok(Err(ReceiptIntakeError::NotPending)),
            ReconcilePending::DispatchMismatch => return Ok(Err(ReceiptIntakeError::DispatchMismatch)),
            ReconcilePending::NoCommandState => return Ok(Err(ReceiptIntakeError::NoCommandState)),
            ReconcilePending::Refused(classification, reason) => {
                return Ok(Err(ReceiptIntakeError::Refused { classification, reason }));
            }
        }
        if let Some(existing) = load(&reader, scope, &reference)? {
            return Ok(if existing.dispatched == *dispatched {
                Ok(())
            } else {
                Err(ReceiptIntakeError::DispatchMismatch)
            });
        }
        let body = serde_json::to_string(&Retained {
            receipt: completion.receipt.clone(),
            dispatched: dispatched.clone(),
        })?;
        store.conn.execute(
            &format!("INSERT INTO \"{TABLE}\" (\"reference\", \"scope\", \"world\", \"command_id\", \"generation\", \"retained_at\", \"body\") VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)"),
            params![reference.0, scope, MAIN_WORLD, inv.command_id, generation, retained_at, body],
        )?;
        Ok(Ok(()))
    })?;
    outcome.map(|()| reference)
}

fn repins(dispatched: &DispatchedCommand) -> Result<bool, CanonicalJsonError> {
    Ok(DispatchedCommand::pin(
        dispatched.invocation.clone(),
        dispatched.execution_profile.clone(),
    )? == *dispatched)
}

fn load<S: SqlEngine>(
    reader: &HostReader<'_, S>,
    scope: &str,
    reference: &Digest,
) -> Result<Option<Retained>, CellError> {
    reader.check_live()?;
    let Some(body) = reader.conn.query_optional(
        &format!("SELECT \"body\" FROM \"{TABLE}\" WHERE \"reference\" = ?1 AND \"scope\" = ?2 AND \"world\" = ?3"),
        params![reference.0, scope, MAIN_WORLD],
        |row| row.get::<String>(0),
    )? else {
        return Ok(None);
    };
    let retained: Retained = serde_json::from_str(&body)?;
    if retained.receipt.content_digest()? != *reference {
        return Err(CellError::Encoding(
            "retained Function receipt does not match its digest".to_owned(),
        ));
    }
    Ok(Some(retained))
}

enum PendingDispatch {
    None,
    Malformed,
    Valid {
        invocation: Box<FunctionInvocation>,
        execution_profile: Option<Digest>,
        receiving_action: Option<String>,
    },
}

fn extract_pending_dispatch(pending: &PendingCommand) -> PendingDispatch {
    let Some(payload) = pending
        .command
        .command
        .get("payload")
        .and_then(Value::as_object)
    else {
        return PendingDispatch::None;
    };
    match payload.get("type").and_then(Value::as_str) {
        Some(FUNCTION_PAYLOAD_TYPE) => payload
            .get("invocation")
            .and_then(|v| norn_ir::runtime::decode::<FunctionInvocation>(v).ok())
            .map_or(PendingDispatch::Malformed, |inv| PendingDispatch::Valid {
                invocation: Box::new(inv),
                execution_profile: None,
                receiving_action: None,
            }),
        Some(CONNECTOR_COMMAND_PAYLOAD_TYPE) if payload.contains_key("functionBinding") => {
            let Ok(Some(b)) = parse_pinned_binding(payload) else {
                return PendingDispatch::Malformed;
            };
            let Ok(inv) = derive_invocation(
                &pending.command.command_id,
                pending.command.generation,
                payload,
                &b,
            ) else {
                return PendingDispatch::Malformed;
            };
            PendingDispatch::Valid {
                invocation: Box::new(inv),
                execution_profile: Some(b.execution_profile),
                receiving_action: Some(b.receiving_action),
            }
        }
        Some(_) | None => PendingDispatch::None,
    }
}

#[allow(
    clippy::option_option,
    reason = "None = dispatch mismatch; Some(opt) = matched with optional receiving action"
)]
fn delivers(
    pending: &PendingCommand,
    receipt: &FunctionReceipt,
    dispatched: &DispatchedCommand,
) -> Option<Option<String>> {
    let PendingDispatch::Valid {
        invocation,
        execution_profile,
        receiving_action,
    } = extract_pending_dispatch(pending)
    else {
        return None;
    };
    if *invocation != dispatched.invocation
        || execution_profile
            .as_ref()
            .is_some_and(|p| *p != dispatched.execution_profile)
    {
        return None;
    }
    pending
        .result
        .as_ref()
        .and_then(|v| norn_ir::runtime::decode::<FunctionReceipt>(v).ok())
        .is_some_and(|recorded| recorded == *receipt)
        .then_some(receiving_action)
}

fn command_state<S: SqlEngine>(
    reader: &HostReader<'_, S>,
    command_id: &str,
) -> Result<Option<(CommandState, FactVersion)>, CellError> {
    let Some(record) = reader.object(MAIN_WORLD, FUNCTION_COMMAND_TYPE, command_id)? else {
        return Ok(None);
    };
    Ok(record
        .values
        .get("state")
        .and_then(|s| norn_ir::runtime::decode::<CommandState>(s).ok())
        .map(|s| (s, FactVersion(record.version))))
}

fn matches_receiving_action(batch: &CommitBatch, expected_action: &str) -> bool {
    let mut matched = false;
    for write in &batch.writes {
        if let FactWriteRow::Put {
            object_type,
            values,
            ..
        } = write
            && object_type == norn_kernel::ACTION_CALL_TYPE
        {
            if values.get("actionId").and_then(Value::as_str) != Some(expected_action) {
                return false;
            }
            matched = true;
        }
    }
    matched
}

pub(crate) fn follows_floor<E: SqlEngine>(
    conn: &E,
    batch: &CommitBatch,
) -> Result<bool, CellError> {
    let Some(Consumption::Result {
        command_id,
        generation,
    }) = &batch.consumes
    else {
        return Ok(false);
    };
    let Some(gen_sql) = i64::try_from(*generation)
        .ok()
        .filter(|g| *g <= crate::engine::MAX_SAFE_INTEGER)
    else {
        return Ok(true);
    };
    let function = conn.query_optional(
        &format!(
            "SELECT json_type(\"command\", '$.payload.type') = 'text' AND (json_extract(\"command\", '$.payload.type') = ?3 OR (json_extract(\"command\", '$.payload.type') = ?4 AND json_type(\"command\", '$.payload.functionBinding') = 'object')) FROM \"{OUTBOX}\" WHERE \"command_id\" = ?1 AND \"generation\" = ?2 AND \"consumed_commit_seq\" IS NULL AND \"result\" IS NOT NULL LIMIT 1"
        ),
        params![command_id, gen_sql, FUNCTION_PAYLOAD_TYPE, CONNECTOR_COMMAND_PAYLOAD_TYPE],
        |row| row.get::<Option<i64>>(0),
    )?;
    Ok(function.is_none_or(|f| f == Some(1)))
}

pub(crate) fn check_consumption<S: SqlEngine, E, C, I>(
    reader: &HostReader<'_, S>,
    commit: &CellCommit<E, C, I>,
    batch: &CommitBatch,
    (receipts, scope, now): (&ReceiptHost, &str, LogicalTime),
) -> Result<(), CommitError<CellError>> {
    let Some(consumed) = &commit.consumes else {
        return Ok(());
    };
    let refused = || CommitError::ReceiptNotAccepted {
        consumed: consumed.clone(),
    };
    let dispatch = match consumed {
        Consumed::Result {
            command,
            generation,
        } => reader
            .pending_result(&command.0, generation.0)
            .map_err(CommitError::Host)?
            .map_or(PendingDispatch::None, |p| extract_pending_dispatch(&p)),
        Consumed::Timer { .. } | Consumed::Observation { .. } => PendingDispatch::None,
    };
    let (inv, receiving_action) = match dispatch {
        PendingDispatch::None => return Ok(()),
        PendingDispatch::Malformed => return Err(refused()),
        PendingDispatch::Valid {
            invocation,
            receiving_action,
            ..
        } => (invocation, receiving_action),
    };
    let authorizer = receipts.authorizer.as_deref().ok_or_else(refused)?;
    let now = now.max(LogicalTime::from_millis(
        reader.clock_floor().map_err(CommitError::Host)?,
    ));
    let expired = !ReconcilePolicy::DEFAULT.accept_late && now.as_millis() > inv.deadline_millis;
    if inv.tenant != scope
        || inv.world != MAIN_WORLD
        || expired
        || receiving_action
            .as_deref()
            .is_some_and(|exp| !matches_receiving_action(batch, exp))
    {
        return Err(refused());
    }
    authorizer
        .authorize(&ResultAuthzRequest {
            tenant: &inv.tenant,
            authority: &inv.authority,
            command: &inv.command_id,
            manifest: &inv.manifest,
            destination: inv.destination.as_ref(),
            now,
        })
        .map_err(|_denied| refused())
}

struct View<'r, 's, S: SqlEngine>(&'r HostReader<'s, S>);

impl<S: SqlEngine> StateView for View<'_, '_, S> {
    type Error = CellError;
    fn fact_version(&self, key: &FactKey) -> Result<FactVersion, CellError> {
        self.0
            .version(MAIN_WORLD, key.object_type.as_str(), &key.key)
            .map(FactVersion)
    }
    fn predicate_members(&self, _: &PredicatePin) -> Result<Vec<MemberPin>, CellError> {
        Err(CellError::ReceiptPinUnqualified)
    }
    fn collection_epoch(&self, _: &str) -> Result<u64, CellError> {
        Err(CellError::ReceiptPinUnqualified)
    }
}

struct RetainedContract;
impl ReceiptValidator for RetainedContract {
    fn validate(&self, _: &DispatchedCommand, _: &FunctionReceipt) -> Result<(), InvalidReceipt> {
        Ok(())
    }
}

enum Resolved {
    Unknown,
    Replayed,
    Accepted(Box<(Acceptance, FunctionReceipt, Option<String>)>),
}

impl AcceptedReceiptStore for Resolved {
    type Error = CellError;
    fn resolve(&self, _: &Digest) -> Result<ReceiptResolution<'_>, CellError> {
        Ok(match self {
            Self::Unknown => ReceiptResolution::Unknown,
            Self::Replayed => ReceiptResolution::Replayed,
            Self::Accepted(ev) => ReceiptResolution::Accepted {
                acceptance: &ev.0,
                receipt: &ev.1,
            },
        })
    }
}

pub(crate) fn resolve<E, C, I, S: SqlEngine>(
    cell: &SqliteCell<E, C, I, S>,
    reference: &ReceiptReference,
    manifest: &Digest,
) -> Result<Option<ReceiptBinding<JsonObject>>, ReceiptBindingError<CellError>> {
    let Some(authorizer) = cell.receipts.authorizer.as_deref() else {
        return Ok(None);
    };
    let store = cell.owner();
    if store.fork_pin().is_some() {
        return bind_receipt(&Resolved::Unknown, reference).map(Some);
    }
    let resolved = store
        .write_tx(|| {
            Ok(evidence(
                store,
                &cell.scope,
                cell.now(),
                authorizer,
                reference.digest(),
                manifest,
            ))
        })
        .map_err(ReceiptBindingError::Store)??;
    let receiving_action = match &resolved {
        Resolved::Accepted(ev) => ev.2.clone(),
        Resolved::Unknown | Resolved::Replayed => None,
    };
    let mut binding = bind_receipt(&resolved, reference)?;
    if let Some(action_id) = receiving_action {
        binding = binding.with_receiving_action(action_id);
    }
    Ok(Some(binding))
}

fn evidence<S: SqlEngine>(
    store: &HostStore<S>,
    scope: &str,
    now: LogicalTime,
    authorizer: &dyn ResultAuthorizer,
    reference: &Digest,
    manifest: &Digest,
) -> Result<Resolved, ReceiptBindingError<CellError>> {
    let reader = store.read();
    let now = now.max(LogicalTime::from_millis(
        reader.clock_floor().map_err(ReceiptBindingError::Store)?,
    ));
    let Some(retained) = load(&reader, scope, reference).map_err(ReceiptBindingError::Store)?
    else {
        return Ok(Resolved::Unknown);
    };
    if retained.receipt.manifest != *manifest {
        return Ok(Resolved::Unknown);
    }
    if !repins(&retained.dispatched)? {
        return Err(ReceiptBindingError::Mismatch);
    }
    let receipt = &retained.receipt;
    let command = CommandId(receipt.command_id.clone());
    let completion = Completion {
        receipt,
        command: &command,
        generation: Generation(receipt.run.generation),
        authenticated_executor: Some(receipt.provenance.executor.as_str()),
    };
    let checks = ResultChecks {
        authorizer,
        validator: &RetainedContract,
    };
    match reconcile_pending(
        &reader,
        scope,
        now,
        &retained.dispatched,
        &completion,
        &checks,
    )
    .map_err(ReceiptBindingError::Store)?
    {
        ReconcilePending::Accepted(mut out) => {
            out.acceptance.reads.push(FactExpectation {
                key: FactKey::new(FUNCTION_COMMAND_TYPE, receipt.command_id.as_str()),
                expected: out.state_version,
            });
            Ok(Resolved::Accepted(Box::new((
                out.acceptance,
                retained.receipt,
                out.receiving_action,
            ))))
        }
        ReconcilePending::NotPending => {
            if reader
                .pending_command(&receipt.command_id)
                .map_err(ReceiptBindingError::Store)?
                .is_some()
            {
                Err(ReceiptBindingError::NotAccepted)
            } else {
                Ok(Resolved::Replayed)
            }
        }
        ReconcilePending::DispatchMismatch | ReconcilePending::NoCommandState => {
            Err(ReceiptBindingError::Mismatch)
        }
        ReconcilePending::Refused(_, _) => Err(ReceiptBindingError::NotAccepted),
    }
}
