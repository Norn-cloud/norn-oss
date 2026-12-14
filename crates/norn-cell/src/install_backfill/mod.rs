//! Atomic definition installation with governed, authorized backfill actions
//! (`HOST-INSTALL-LIVE-1`).
//!
//! Runs preflight, candidate DDL, the definition-version commit, an ordered
//! sequence of admitted [`BackfillActionCall`]s executed through the kernel's
//! real [`commit_action`] boundary (with [`ActionAuthorizer`] enforcement and
//! sealed `Proposed -> authorize_with -> check -> seal` commit admission), and
//! final post-backfill `HOST-INSTALL-LIVE-1` law validation inside a single
//! SQLite transaction. Any refusal rolls back DDL, definitions, and every
//! backfill commit together.

mod tx_host;

use std::cell::RefCell;
use std::collections::{BTreeMap, BTreeSet};

use norn_ir::{ArtifactEnvelope, ArtifactKind, ArtifactPayload, JsonValue, RuleRoot};
use norn_kernel::cell_host::JsonObject;
use norn_kernel::{
    ActionAuthorizer, ActionCall, ActionOutcome, ActionSliceExtensions, DecisionBinding,
    DecisionTurn, FactEvent, LogicalTime, SynchronousRule, World, commit_action,
};

use crate::admitted::AdmittedDefinitions;
use crate::codec::hash_json;
use crate::engine::{SqlEngine, params};
use crate::error::CellError;
use crate::host::SqliteCell;
use crate::model::Model;
use crate::read::{HostReader, active_definition_version, to_i64};
use crate::store::{
    CandidateValidator, CommitBatch, DefinitionInstallContext, DefinitionInstallRecord,
    InstalledDefinitionInput, InstalledDefinitionSet, MAIN_WORLD, Receipt, ReceiptBody,
    apply_marking_definition_changes, definition_event, preflight_definition_install,
};
use crate::system::{
    DEFINITION_ACTIVE, DEFINITION_ADMISSION_RECEIPT, DEFINITION_LAYOUT, DEFINITION_REGISTRY,
    DEFINITION_VERSION, META,
};
use crate::write::Writer;
use tx_host::BackfillTxHost;

/// One governed action invocation executed atomically during a definition
/// migration backfill (`HOST-INSTALL-LIVE-1`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BackfillActionCall {
    /// Admitted `actionId` in the candidate definition set.
    pub action_id: String,
    /// Authenticated principal invoking the backfill action.
    pub actor: String,
    /// Explicit scope dimensions required by the action.
    pub scope: BTreeMap<String, String>,
    /// Raw action input payload.
    pub input: JsonObject,
    /// Deterministic idempotency key for this backfill call.
    pub idempotency_key: String,
}

impl<S: SqlEngine> SqliteCell<FactEvent, JsonObject, JsonObject, S> {
    /// Install a checker-admitted definition set together with an ordered
    /// sequence of governed backfill action calls in a single atomic store
    /// transaction (`HOST-INSTALL-LIVE-1`).
    ///
    /// Every backfill call runs through the kernel's [`commit_action`] path
    /// against `candidate_model`, enforcing `authorizer`, `ACTOR-STAMP-1`,
    /// link/slot invariants, disputed-subject checks, and zero side-effect
    /// sealing (no enqueued commands, scheduled timers, or consumed
    /// deliveries). After all backfill calls commit inside the transaction,
    /// `HOST-INSTALL-LIVE-1` proves every live object against the candidate's
    /// governing laws. Any authorization, action, commit, or law refusal rolls
    /// back DDL, definitions, and every backfill write together.
    ///
    /// # Errors
    ///
    /// A version conflict, authorization denial, action/commit refusal,
    /// live-data law refusal, or store error; nothing is installed on error.
    pub fn install_definitions_with_backfill(
        &mut self,
        candidate_model: Model,
        input: &InstalledDefinitionInput,
        expected_version: Option<u64>,
        backfill: &[BackfillActionCall],
        authorizer: &dyn ActionAuthorizer,
    ) -> Result<InstalledDefinitionSet, CellError> {
        let envelopes: Vec<ArtifactEnvelope> = serde_json::from_str(&input.canonical_set)?;
        let admitted_defs = AdmittedDefinitions::from_envelopes(&envelopes)?;
        let mut seen_keys = BTreeSet::new();
        for call in backfill {
            if admitted_defs.action(&call.action_id).is_none() {
                return Err(CellError::DefinitionMigrationRefused(format!(
                    "migration backfill names unknown action '{}'",
                    call.action_id
                )));
            }
            if !seen_keys.insert((call.action_id.as_str(), call.idempotency_key.as_str())) {
                return Err(CellError::DefinitionMigrationRefused(format!(
                    "migration backfill repeats idempotency key '{}' for action '{}'",
                    call.idempotency_key, call.action_id
                )));
            }
        }
        let rules = load_backfill_rules(&envelopes, &admitted_defs, backfill, input)?;
        let step_laws = backfill_step_laws(&self.store.model, &candidate_model);
        let candidate_catalog = candidate_model
            .type_catalog()
            .with_governing_laws(&step_laws)
            .with_transition_guards(admitted_defs.guards())
            .with_action_rules(&rules);

        let cell: &Self = self;
        let (installed, receipts, boundary) = cell.store.write_tx(|| {
            let (installed, receipts) = run_install_and_backfill_tx(
                cell,
                &candidate_model,
                &candidate_catalog,
                &step_laws,
                &admitted_defs,
                input,
                expected_version,
                backfill,
                authorizer,
            )?;
            let cached = cell.store.quantity_boundary_cached();
            let boundary = if cached.is_none()
                && receipts
                    .first()
                    .is_some_and(|receipt| receipt.body.quantity.is_some())
            {
                crate::quantity::format_boundary(&cell.store.conn)?
            } else {
                cached
            };
            Ok((installed, receipts, boundary))
        })?;
        self.store.quantity_boundary.set(boundary);

        self.store.model = candidate_model;
        *self.store.disclosure_catalog.borrow_mut() = None;
        self.store
            .verified_receipts
            .borrow_mut()
            .model_hashes
            .clear();
        for receipt in &receipts {
            if self.store.transparency.borrow().len().checked_add(1)
                == Some(receipt.body.commit_seq)
            {
                self.store
                    .transparency
                    .borrow_mut()
                    .push(receipt.hash.clone());
            } else if let Err(error) = self.store.refresh_transparency() {
                tracing::warn!(%error, "committed backfill receipt; transparency refresh deferred");
            }
        }
        if let Some(last) = receipts.last() {
            self.store.checkpoint_after_commit(last);
        }
        #[cfg(feature = "native")]
        self.store.export_notify.notify_one();
        self.advance_to(LogicalTime::from_millis(installed.installed_at));
        Ok(installed)
    }
}

/// Governing laws active during each in-transaction backfill commit.
///
/// Every law already present in `previous` and every candidate law whose
/// subject is a newly added type (not in `previous`) runs on every backfill
/// step. Only newly introduced laws targeting a pre-existing type (such as
/// `plan.PurchaseOrder.requires_otb_bindings` on `supply.PurchaseOrder` when
/// backfilling a multi-line submitted legacy purchase order one line binding
/// per governed call) are deferred to the end-of-transaction
/// `validate_candidate_laws` proof inside the same atomic SQLite transaction
/// (`HOST-INSTALL-LIVE-1`).
fn backfill_step_laws(previous: &Model, candidate: &Model) -> Vec<ArtifactEnvelope> {
    candidate
        .law_artifacts()
        .iter()
        .filter(|law| {
            if previous.law_artifacts().contains(law) {
                return true;
            }
            let subject = if let ArtifactPayload::Law(payload) = &law.payload
                && let Some(JsonValue::String(subject)) = payload.subject.as_value()
            {
                Some(subject.as_str())
            } else {
                None
            };
            subject.is_none_or(|name| {
                !previous.has_type(name)
                    && !previous
                        .interfaces()
                        .any(|iface| iface.name.as_str() == name)
            })
        })
        .cloned()
        .collect()
}

#[allow(
    clippy::too_many_arguments,
    reason = "single-transaction install + backfill coordinator borrowing cell, candidate model, catalog, and authorizer"
)]
fn run_install_and_backfill_tx<S: SqlEngine>(
    cell: &SqliteCell<FactEvent, JsonObject, JsonObject, S>,
    candidate_model: &Model,
    candidate_catalog: &norn_kernel::TypeCatalog<'_>,
    step_laws: &[ArtifactEnvelope],
    admitted_defs: &AdmittedDefinitions,
    input: &InstalledDefinitionInput,
    expected_version: Option<u64>,
    backfill: &[BackfillActionCall],
    authorizer: &dyn ActionAuthorizer,
) -> Result<(InstalledDefinitionSet, Vec<Receipt>), CellError> {
    cell.store.refuse_fork_write()?;
    let actual_version = active_definition_version(&cell.store.conn)?;
    crate::read::refuse_stale_model(&cell.store.conn, &cell.store.model, actual_version)?;
    check_fork_precondition(cell, actual_version)?;
    let cell_scope =
        crate::definition_scope::effective_cell_scope(&cell.store.conn, Some(cell.scope.as_str()))?;
    validate_backfill_scopes(&cell_scope, backfill)?;

    let previous_canonical_set = cell
        .store
        .read()
        .installed_definitions(None)?
        .map(|existing| existing.canonical_set);
    let install_ctx = DefinitionInstallContext {
        candidate_model,
        input,
        expected_version,
        retained: None,
        riding: &[],
        committed: None,
        deferred_law_check: true,
    };
    let preflight = preflight_definition_install(
        &cell.store.conn,
        &cell.store.model,
        &install_ctx,
        actual_version,
        None,
        Some(cell.scope.as_str()),
    )?;
    crate::definition_scope::check_install_policy(&cell.store.conn, input, false)?;
    crate::definition_scope::bind_cell_scope(&cell.store.conn, cell.scope.as_str())?;
    crate::migration::apply_model_migration(
        &cell.store.conn,
        &cell.store.model,
        candidate_model,
        &preflight.migration,
    )?;
    apply_marking_definition_changes(&cell.store.conn, &cell.store.model, candidate_model)?;

    let backfill_count = u64::try_from(backfill.len())
        .map_err(|_overflow| CellError::OutOfRange("backfill count"))?;
    let (installed, install_receipt, atomic_through) = write_definition_install_commit(
        cell,
        candidate_model,
        input,
        actual_version,
        (preflight.installed, preflight.quantity),
        backfill_count,
    )?;
    let mut tx_host = BackfillTxHost {
        conn: &cell.store.conn,
        model: candidate_model,
        step_laws,
        mapping_plans: &cell.store.mapping_plans,
        candidate_validator: cell.store.candidate_validator.get(),
        fork: cell.store.fork.as_ref(),
        scope: cell.scope.as_str(),
        definitions_version: installed.version,
        atomic_through,
        now: LogicalTime::from_millis(installed.installed_at),
        receipts: &cell.receipts,
        committed_receipts: vec![install_receipt],
    };
    execute_backfill_calls(
        &mut tx_host,
        candidate_catalog,
        admitted_defs,
        installed.version,
        backfill,
        authorizer,
        atomic_through,
    )?;
    crate::migration::path_equations::validate_candidate_path_equations(
        &cell.store.conn,
        &cell.store.model,
        candidate_model,
        true,
    )?;
    let v2_checked = crate::migration::v2_laws::validate_candidate_v2_laws(
        &cell.store.conn,
        &cell.store.model,
        candidate_model,
        (
            previous_canonical_set.as_deref(),
            input.canonical_set.as_str(),
        ),
        &preflight.migration.candidate_catalog,
        (installed.installed_at, true),
    )?;
    let checked = crate::migration::validate_candidate_laws(
        &cell.store.conn,
        &cell.store.model,
        candidate_model,
        preflight.migration.previous_catalog.as_deref(),
        &preflight.migration.candidate_catalog,
        true,
    )?;
    cell.store
        .law_checked
        .set(checked.saturating_add(v2_checked));
    Ok((installed, tx_host.committed_receipts))
}

fn validate_backfill_scopes(
    cell_scope: &norn_ir::ScopeRef,
    backfill: &[BackfillActionCall],
) -> Result<(), CellError> {
    if backfill.is_empty() {
        return Ok(());
    }
    let (Some(bound_org), Some(bound_env)) = (
        cell_scope
            .org_id
            .as_deref()
            .filter(|s| !s.trim().is_empty()),
        cell_scope
            .environment_id
            .as_deref()
            .filter(|s| !s.trim().is_empty()),
    ) else {
        return Err(CellError::DefinitionMigrationRefused(
            "migration backfill requires a cell bound to both orgId and environmentId".to_owned(),
        ));
    };
    for call in backfill {
        let requested_org = call
            .scope
            .get("orgId")
            .map(String::as_str)
            .filter(|s| !s.trim().is_empty());
        let requested_env = call
            .scope
            .get("environmentId")
            .map(String::as_str)
            .filter(|s| !s.trim().is_empty());
        if requested_org != Some(bound_org) || requested_env != Some(bound_env) {
            return Err(CellError::DefinitionMigrationRefused(format!(
                "migration backfill action '{}' scope ({requested_org:?}/{requested_env:?}) does not match cell scope ({bound_org:?}/{bound_env:?})",
                call.action_id
            )));
        }
    }
    Ok(())
}

fn execute_backfill_calls<S: SqlEngine>(
    tx_host: &mut BackfillTxHost<'_, S>,
    candidate_catalog: &norn_kernel::TypeCatalog<'_>,
    admitted_defs: &AdmittedDefinitions,
    version: u64,
    backfill: &[BackfillActionCall],
    authorizer: &dyn ActionAuthorizer,
    atomic_through: Option<u64>,
) -> Result<(), CellError> {
    for (idx, call) in backfill.iter().enumerate() {
        let Some(admitted_action) = admitted_defs.action(&call.action_id) else {
            return Err(CellError::DefinitionMigrationRefused(format!(
                "migration backfill names unknown action '{}'",
                call.action_id
            )));
        };
        let turn_id = format!("backfill:{version}:{idx}:{}", call.idempotency_key);
        let kernel_call = ActionCall {
            action: &admitted_action.root,
            action_artifact_id: &admitted_action.artifact_id,
            action_version: &admitted_action.version,
            scope: call.scope.clone(),
            actor: call.actor.clone(),
            approved_intent: None,
            input: call.input.clone(),
            idempotency_key: call.idempotency_key.clone(),
            object_type: None,
            turn: DecisionTurn {
                id: turn_id,
                now: tx_host.now,
                world: World::Main,
                consumes: None,
            },
            trace: None,
        };
        match commit_action(tx_host, candidate_catalog, &kernel_call, authorizer) {
            Ok(ActionOutcome::Committed { .. }) => {}
            Ok(ActionOutcome::Replayed { .. }) => {
                return Err(CellError::DefinitionMigrationRefused(format!(
                    "migration backfill action '{}' idempotency key '{}' already committed",
                    call.action_id, call.idempotency_key
                )));
            }
            Err(norn_kernel::ActionRefusal::Decision(norn_kernel::DecisionRefusal::Host(
                host_error,
            ))) => return Err(host_error),
            Err(refusal) => {
                return Err(CellError::DefinitionMigrationRefused(format!(
                    "migration backfill action '{}' refused ({}): {refusal}",
                    call.action_id,
                    refusal.code()
                )));
            }
        }
    }
    if let Some(expected_end) = atomic_through
        && tx_host
            .committed_receipts
            .last()
            .map(|receipt| receipt.body.commit_seq)
            != Some(expected_end)
    {
        return Err(CellError::DefinitionMigrationRefused(
            "migration backfill did not close its atomic commit frontier".to_owned(),
        ));
    }
    Ok(())
}

fn check_fork_precondition<S: SqlEngine>(
    cell: &SqliteCell<FactEvent, JsonObject, JsonObject, S>,
    actual_version: Option<u64>,
) -> Result<(), CellError> {
    if let Some(pre) = cell.store.commit_precondition.borrow().as_ref() {
        if actual_version != pre.expected_definitions_version {
            return Err(CellError::ForkMergeRefused {
                reason: Box::new(crate::fork_merge::ForkMergeRefusalReason::ReplayRejected {
                    action_id: String::new(),
                    idempotency_key: String::new(),
                    code: "core.world.definition_mismatch".to_owned(),
                    detail: format!(
                        "active definitions version moved from {:?} to {:?} before commit",
                        pre.expected_definitions_version, actual_version
                    ),
                }),
            });
        }
        let tx_head = crate::fork::copied_head(&cell.store.conn, &cell.store.model)?;
        if tx_head != (pre.expected_head.commits, pre.expected_head.hash.clone()) {
            return Err(CellError::ForkMergeRefused {
                reason: Box::new(crate::fork_merge::ForkMergeRefusalReason::ReplayRejected {
                    action_id: String::new(),
                    idempotency_key: String::new(),
                    code: "core.world.main_moved".to_owned(),
                    detail: format!(
                        "main head moved from commit {} to {} before commit",
                        pre.expected_head.commits, tx_head.0
                    ),
                }),
            });
        }
    }
    Ok(())
}

fn prepare_install_batch<S: SqlEngine>(
    cell: &SqliteCell<FactEvent, JsonObject, JsonObject, S>,
    candidate_model: &Model,
    input: &InstalledDefinitionInput,
    actual_version: Option<u64>,
    version: u64,
    quantity: Option<crate::store::QuantityBatch<norn_ir::quantity_ledger::QuantityRequest>>,
) -> Result<
    (
        CommitBatch,
        Option<norn_ir::RuntimeValue>,
        Option<crate::quantity::FormatBoundary>,
    ),
    CellError,
> {
    let def_event = definition_event(
        version,
        actual_version,
        &input.receipt_sha256,
        &input.registry,
        &input.diff,
        input.readmission.as_ref(),
    )?;
    let mut batch = CommitBatch {
        world: MAIN_WORLD.to_owned(),
        scope: cell.scope.clone(),
        logical_time: input.installed_at,
        events: vec![def_event],
        ..CommitBatch::default()
    };
    crate::quantity::install::attach(&mut batch, quantity, version);
    let quantity_input = crate::quantity::install::pin_retry_input(&mut batch, version)?;
    let boundary = crate::quantity::admission_boundary(
        &cell.store.conn,
        cell.store.quantity_boundary_cached(),
    )?;
    let (admitted, new_boundary) = crate::quantity::admit_events(
        &cell.store.conn,
        candidate_model,
        std::borrow::Cow::Owned(batch),
        boundary,
        None,
    )?;
    Ok((admitted.into_owned(), quantity_input, new_boundary))
}

fn write_definition_install_commit<S: SqlEngine>(
    cell: &SqliteCell<FactEvent, JsonObject, JsonObject, S>,
    candidate_model: &Model,
    input: &InstalledDefinitionInput,
    actual_version: Option<u64>,
    (mut installed, quantity): (
        InstalledDefinitionSet,
        Option<crate::store::QuantityBatch<norn_ir::quantity_ledger::QuantityRequest>>,
    ),
    backfill_count: u64,
) -> Result<(InstalledDefinitionSet, Receipt, Option<u64>), CellError> {
    let reader = HostReader::new(&cell.store.conn, candidate_model);
    if input.installed_at < reader.clock_floor()? {
        return Err(CellError::Quantity(
            norn_kernel::quantity::QuantityError::ClockRegression,
        ));
    }
    let commit_seq = reader.next_commit_seq()?;
    let atomic_through = (backfill_count > 0)
        .then(|| {
            commit_seq
                .checked_add(backfill_count)
                .ok_or(CellError::OutOfRange("commit sequence"))
        })
        .transpose()?;
    installed.commit_seq = commit_seq;
    let version = installed.version;
    let (batch, quantity_input, new_boundary) = prepare_install_batch(
        cell,
        candidate_model,
        input,
        actual_version,
        version,
        quantity,
    )?;
    let request_hash = hash_json(&batch)?;
    persist_definition_rows(&cell.store.conn, candidate_model, &installed)?;
    let mut writer = Writer::new(&cell.store.conn, candidate_model, &batch, commit_seq);
    let watch = crate::automation_outbox::capture_before(
        &writer.reader(),
        &batch,
        crate::automation_outbox::preimage_limit(None),
    )?;
    let automation = crate::automation_outbox::record(
        &writer.reader(),
        &batch,
        &[],
        commit_seq,
        version,
        &watch,
        None,
    )?;
    run_candidate_validator(
        cell.store.candidate_validator.get(),
        &writer,
        &cell.store.mapping_plans,
        &batch,
        true,
    )?;
    let quantity_result = writer.apply_quantity()?;
    let (first_event_seq, ledger_head, entries) =
        writer.append_events(cell.store.fork.as_ref(), None, None)?;
    if let Some(boundary) = new_boundary {
        crate::quantity::establish_boundary(&cell.store.conn, boundary)?;
    }
    let mut body = install_receipt_body(
        (commit_seq, version, atomic_through),
        &batch,
        request_hash,
        (first_event_seq, ledger_head),
        cell.store.fork.clone(),
    );
    body.quantity_result = crate::store::ReceiptQuantityResults::from_option(quantity_result);
    body.event_count =
        u64::try_from(entries.len()).map_err(|_range| CellError::OutOfRange("install events"))?;
    let (receipt, _) = writer.write_receipt(body)?;
    let install_record = DefinitionInstallRecord {
        installed: installed.clone(),
        model: candidate_model.definitions_snapshot(),
        diff: input.diff.clone(),
        readmission: input.readmission.clone(),
        retained: None,
        riding: Vec::new(),
    };
    update_clock_and_journal(
        &cell.store.conn,
        candidate_model,
        &batch,
        &receipt,
        (Some(&install_record), quantity_input.as_ref()),
        &automation,
        &entries,
    )?;
    Ok((installed, receipt, atomic_through))
}

fn install_receipt_body(
    (commit_seq, definitions_version, atomic_through): (u64, u64, Option<u64>),
    batch: &CommitBatch,
    request_hash: String,
    (first_event_seq, ledger_head): (u64, String),
    fork_pin: Option<crate::fork::ForkPin>,
) -> ReceiptBody {
    ReceiptBody {
        commit_seq,
        definitions_version,
        world: batch.world.clone(),
        logical_time: batch.logical_time,
        idempotency_key: batch.idempotency_key.clone(),
        request_hash,
        quantity: crate::store::ReceiptQuantityRequests::from_option(batch.quantity.clone()),
        quantity_result: crate::store::ReceiptQuantityResults::None,
        quantity_intent: batch.quantity_intent.clone(),
        consumed: None,
        written: Vec::new(),
        linked: Vec::new(),
        first_event_seq,
        event_count: 1,
        ledger_head,
        enqueued: Vec::new(),
        scheduled: Vec::new(),
        fork_pin,
        atomic_through: crate::store::AtomicBackfillSpan::from_option(atomic_through),
    }
}

impl ReceiptBody {
    /// True when `commit_seq < atomic_through` inside an atomic backfill span.
    #[must_use]
    pub const fn is_incomplete_atomic_frontier(&self) -> bool {
        matches!(
            self.atomic_through,
            crate::store::AtomicBackfillSpan::Through(end) if self.commit_seq < end
        )
    }
}

pub(crate) fn run_candidate_validator<S: SqlEngine>(
    validator: Option<CandidateValidator<S>>,
    writer: &Writer<'_, S>,
    mapping_plans: &RefCell<crate::mapping_bundle::MappingPlanCache>,
    batch: &CommitBatch,
    is_install: bool,
) -> Result<(), CellError> {
    if let Some(validate) = validator {
        let validator_disputes = RefCell::default();
        let reader = writer
            .reader()
            .with_mapping_plans(mapping_plans)
            .with_transaction_source_disputes(&validator_disputes);
        validate(&reader, batch, is_install)?;
    }
    Ok(())
}

fn persist_definition_rows<S: SqlEngine>(
    conn: &S,
    candidate_model: &Model,
    installed: &InstalledDefinitionSet,
) -> Result<(), CellError> {
    let version_sql = to_i64(installed.version, "definitions version")?;
    conn.definition_writes(|| {
        conn.execute(
            &format!(
                "INSERT INTO \"{DEFINITION_VERSION}\" (\"version\", \"receipt_sha256\", \"canonical_set\", \"model_hash\", \"ddl_hash\", \"installed_at\", \"commit_seq\") VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)"
            ),
            params![
                version_sql,
                installed.receipt_sha256,
                installed.canonical_set,
                installed.model_hash,
                installed.ddl_hash,
                to_i64(installed.installed_at, "definitions installed_at")?,
                to_i64(installed.commit_seq, "commit_seq")?,
            ],
        )?;
        let registry_json = serde_json::to_string(&installed.registry).map_err(CellError::Json)?;
        conn.execute(
            &format!("INSERT INTO \"{DEFINITION_REGISTRY}\" (\"version\", \"registry\") VALUES (?1, ?2)"),
            params![version_sql, registry_json],
        )?;
        if let Some(receipt) = &installed.admission_receipt {
            conn.execute(
                &format!("INSERT INTO \"{DEFINITION_ADMISSION_RECEIPT}\" (\"version\", \"receipt\") VALUES (?1, ?2)"),
                params![version_sql, receipt],
            )?;
        }
        if let Some(layout) = &installed.layout {
            conn.execute(
                &format!("INSERT INTO \"{DEFINITION_LAYOUT}\" (\"version\", \"layout_revision\", \"sidecar\") VALUES (?1, ?2, ?3)"),
                params![version_sql, to_i64(installed.layout_revision, "layout revision")?, layout],
            )?;
        }
        conn.execute(&format!("DELETE FROM \"{DEFINITION_ACTIVE}\" WHERE \"id\" = 1"), params![])?;
        conn.execute(
            &format!("INSERT INTO \"{DEFINITION_ACTIVE}\" (\"id\", \"version\") VALUES (1, ?1)"),
            params![version_sql],
        )?;
        Ok(())
    })?;
    conn.execute(
        &format!("UPDATE \"{META}\" SET \"value\" = ?1 WHERE \"key\" = 'ddl_hash'"),
        params![candidate_model.ddl_hash()],
    )?;
    Ok(())
}

pub(super) fn update_clock_and_journal<S: SqlEngine>(
    conn: &S,
    model: &Model,
    batch: &CommitBatch,
    receipt: &Receipt,
    (install_record, quantity_input): (
        Option<&DefinitionInstallRecord>,
        Option<&norn_ir::RuntimeValue>,
    ),
    automation: &crate::automation_outbox::RecordedAutomation,
    entries: &[crate::read::LedgerEntry],
) -> Result<(), CellError> {
    conn.execute(
        r#"UPDATE "_norn_clock" SET logical_time=?1,commit_seq=?2,receipt_hash=?3 WHERE id=1"#,
        params![
            to_i64(receipt.body.logical_time, "cell clock")?,
            to_i64(receipt.body.commit_seq, "clock commit")?,
            receipt.hash
        ],
    )?;
    crate::export_journal::record(
        conn,
        model,
        batch,
        quantity_input,
        receipt,
        None,
        install_record,
        Some(crate::engine_release::STORAGE_VERSION),
        automation,
        entries,
        None,
    )?;
    Ok(())
}

fn load_backfill_rules(
    envelopes: &[ArtifactEnvelope],
    admitted: &AdmittedDefinitions,
    backfill: &[BackfillActionCall],
    input: &InstalledDefinitionInput,
) -> Result<Vec<SynchronousRule>, CellError> {
    let mut needed = BTreeSet::new();
    for call in backfill {
        if let Some(action) = admitted.action(&call.action_id)
            && let Some(pin) = &action.root.synchronous_rule
        {
            needed.insert((pin.artifact_id.clone(), pin.version.clone()));
        }
    }
    if needed.is_empty() {
        return Ok(Vec::new());
    }
    let receipt_text = input.admission_receipt.as_deref().ok_or_else(|| {
        CellError::DefinitionReceiptInvalid(
            "migration backfill action with synchronous writer requires admission_receipt"
                .to_owned(),
        )
    })?;
    let receipt: serde_json::Value = serde_json::from_str(receipt_text)?;
    let profile_id = receipt
        .get("exprProfile")
        .and_then(serde_json::Value::as_str)
        .ok_or_else(|| {
            CellError::DefinitionReceiptInvalid("admission_receipt missing exprProfile".to_owned())
        })?;
    let environment_hash = receipt
        .pointer("/typeEnv/sha256")
        .and_then(serde_json::Value::as_str)
        .ok_or_else(|| {
            CellError::DefinitionReceiptInvalid(
                "admission_receipt missing typeEnv.sha256".to_owned(),
            )
        })?;
    let binding = DecisionBinding {
        profile_id: profile_id.into(),
        environment_hash: environment_hash.into(),
    };
    let extensions = ActionSliceExtensions::from_artifacts(envelopes)
        .map_err(CellError::DefinitionReceiptInvalid)?;
    let mut roots: BTreeMap<String, RuleRoot> = BTreeMap::new();
    for envelope in envelopes {
        if envelope.kind() == ArtifactKind::Rule {
            let root: RuleRoot =
                serde_json::from_value(serde_json::to_value(envelope.payload.to_json_value())?)?;
            roots.insert(envelope.artifact_id.clone(), root);
        }
    }
    let mut rules = Vec::with_capacity(needed.len());
    for (artifact_id, version) in needed {
        let writer = envelopes
            .iter()
            .find(|a| a.artifact_id == artifact_id && a.version == version)
            .ok_or_else(|| {
                CellError::DefinitionMigrationRefused(format!(
                    "missing pinned synchronous writer '{artifact_id}@{version}'"
                ))
            })?;
        let root = roots.get(&writer.artifact_id).ok_or_else(|| {
            CellError::DefinitionMigrationRefused(format!("missing writer graph '{artifact_id}'"))
        })?;
        let helpers = rule_helper_closure(writer, envelopes, &roots)?;
        let rule = SynchronousRule::admit(
            norn_ir::ActionRuleRef {
                artifact_id,
                version,
            },
            root,
            &helpers,
            binding.clone(),
        )
        .map_err(|err| {
            CellError::DefinitionMigrationRefused(format!("synchronous writer refused: {err}"))
        })?;
        rules.push(rule.with_slice_extensions(extensions.clone()));
    }
    Ok(rules)
}

fn rule_helper_closure(
    writer: &ArtifactEnvelope,
    envelopes: &[ArtifactEnvelope],
    roots: &BTreeMap<String, RuleRoot>,
) -> Result<BTreeMap<String, RuleRoot>, CellError> {
    let mut helpers = BTreeMap::new();
    let mut pending = vec![writer];
    while let Some(current) = pending.pop() {
        for pin in current
            .dependencies
            .iter()
            .filter(|pin| pin.kind == ArtifactKind::Rule)
        {
            let artifact = envelopes
                .iter()
                .find(|a| {
                    a.artifact_id == pin.artifact_id
                        && pin.version.as_deref() == Some(a.version.as_str())
                })
                .ok_or_else(|| {
                    CellError::DefinitionMigrationRefused(format!(
                        "missing rule helper '{}'",
                        pin.artifact_id
                    ))
                })?;
            if let std::collections::btree_map::Entry::Vacant(slot) =
                helpers.entry(pin.artifact_id.clone())
            {
                let root = roots.get(&pin.artifact_id).ok_or_else(|| {
                    CellError::DefinitionMigrationRefused(format!(
                        "missing helper graph '{}'",
                        pin.artifact_id
                    ))
                })?;
                slot.insert(root.clone());
                pending.push(artifact);
            }
        }
    }
    Ok(helpers)
}

/// Shared atomic definition-install + backfill replay tracker used by both
/// native `restore_from` and direct `rebuild_export_history` (`HOST-INSTALL-LIVE-1`).
pub(crate) struct AtomicRestoreSpan {
    end_commit_seq: u64,
    installed_at: u64,
    previous_model: Model,
    previous_canonical_set: Option<String>,
    candidate_canonical_set: String,
}

impl AtomicRestoreSpan {
    /// Validate an install commit against any active atomic span and open a
    /// new deferred span when `atomic_through` extends past `commit_seq`.
    pub(crate) fn begin_install<E: SqlEngine>(
        pending: Option<&Self>,
        store: &crate::store::HostStore<E>,
        record: &crate::export::ExportRecord,
        candidate_canonical_set: &str,
    ) -> Result<Option<Self>, CellError> {
        if pending.is_some() {
            return Err(CellError::HistoricalValueUnproven(
                "nested definition install inside atomic backfill".to_owned(),
            ));
        }
        let Some(end_commit_seq) = record.receipt.body.atomic_through.as_option() else {
            return Ok(None);
        };
        if end_commit_seq <= record.receipt.body.commit_seq {
            return Err(CellError::HistoricalValueUnproven(
                "atomic backfill install must end strictly after install commit".to_owned(),
            ));
        }
        let previous_canonical_set = store
            .read()
            .installed_definitions(None)?
            .map(|existing| existing.canonical_set);
        Ok(Some(Self {
            end_commit_seq,
            installed_at: record.receipt.body.logical_time,
            previous_model: store.model().clone(),
            previous_canonical_set,
            candidate_canonical_set: candidate_canonical_set.to_owned(),
        }))
    }

    /// Verify a non-install commit's `atomic_through` matches the open span.
    pub(crate) fn check_non_install(
        pending: Option<&Self>,
        record: &crate::export::ExportRecord,
    ) -> Result<(), CellError> {
        if let Some(span) = pending {
            if record.receipt.body.atomic_through != Some(span.end_commit_seq) {
                return Err(CellError::HistoricalValueUnproven(
                    "inconsistent atomic definition-install backfill commit".to_owned(),
                ));
            }
        } else if record.receipt.body.atomic_through.is_some() {
            return Err(CellError::HistoricalValueUnproven(
                "unexpected atomic_through outside a definition-install backfill".to_owned(),
            ));
        }
        Ok(())
    }

    /// When `seq` closes the open atomic span, take it and run the full
    /// post-backfill `HOST-INSTALL-LIVE-1` candidate-law scan.
    pub(crate) fn finish_if_closed<E: SqlEngine>(
        pending: &mut Option<Self>,
        store: &crate::store::HostStore<E>,
        seq: u64,
        scope: Option<&str>,
    ) -> Result<(), CellError> {
        if pending
            .as_ref()
            .is_some_and(|span| span.end_commit_seq == seq)
            && let Some(span) = pending.take()
        {
            span.validate_laws(store, scope)?;
        }
        Ok(())
    }

    /// Refuse a replay prefix that ended before closing its active atomic span.
    pub(crate) fn ensure_closed(pending: Option<&Self>) -> Result<(), CellError> {
        if pending.is_some() {
            return Err(CellError::HistoricalValueUnproven(
                "export replay ended inside an incomplete atomic definition-install backfill"
                    .to_owned(),
            ));
        }
        Ok(())
    }

    /// Run the end-of-span `HOST-INSTALL-LIVE-1` candidate-law verification.
    fn validate_laws<E: SqlEngine>(
        &self,
        store: &crate::store::HostStore<E>,
        scope: Option<&str>,
    ) -> Result<(), CellError> {
        let cell_scope = crate::definition_scope::effective_cell_scope(&store.conn, scope)?;
        let candidate_catalog = crate::definition_scope::validated_effective_catalog(
            &self.candidate_canonical_set,
            "candidate",
            &cell_scope,
        )?;
        let previous_catalog = self
            .previous_canonical_set
            .as_deref()
            .map(|canonical_set| {
                crate::definition_scope::validated_effective_catalog(
                    canonical_set,
                    "installed",
                    &cell_scope,
                )
            })
            .transpose()?;
        crate::migration::v2_laws::validate_candidate_v2_laws(
            &store.conn,
            &self.previous_model,
            store.model(),
            (
                self.previous_canonical_set.as_deref(),
                self.candidate_canonical_set.as_str(),
            ),
            &candidate_catalog,
            (self.installed_at, true),
        )?;
        crate::migration::validate_candidate_laws(
            &store.conn,
            &self.previous_model,
            store.model(),
            previous_catalog.as_ref(),
            &candidate_catalog,
            true,
        )?;
        Ok(())
    }
}
