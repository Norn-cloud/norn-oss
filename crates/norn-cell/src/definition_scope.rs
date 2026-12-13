//! Shared cell-scope validation for definition install, check, migration, and restore.

use std::collections::{BTreeMap, BTreeSet};

use norn_checker::EffectiveCatalog;
use norn_checker::entity_scopes::{ScopedView, check_entity_reference_scopes_all};
use norn_ir::{
    ArtifactEnvelope, ArtifactKind, EntityRoot, ObjectTypeDef, ObjectTypeName, Property,
    PropertyConstraints, PropertyId, PropertyType, ResourceStatus, ScopeRef,
};

use crate::engine::{SqlEngine, params};
use crate::error::CellError;
use crate::model::Model;
use crate::store::{HostStore, InstalledDefinitionInput, InstalledDefinitionSet};
use crate::system::META;

fn refused(reason: String) -> CellError {
    CellError::DefinitionMigrationRefused(reason)
}

fn unescape_part(part: &str) -> String {
    let mut out = String::with_capacity(part.len());
    let mut rest = part;
    while !rest.is_empty() {
        if let Some(after) = rest
            .strip_prefix("%2F")
            .or_else(|| rest.strip_prefix("%2f"))
        {
            out.push('/');
            rest = after;
        } else if let Some(after) = rest.strip_prefix("%25") {
            out.push('%');
            rest = after;
        } else if let Some(ch) = rest.chars().next() {
            out.push(ch);
            rest = rest.get(ch.len_utf8()..).unwrap_or("");
        } else {
            break;
        }
    }
    out
}

/// Parse a cell scope key (`{escapedOrgId}/{escapedEnvironmentId}`) into its
/// [`ScopeRef`]. Unrecognized or unbound scope keys fail closed to the empty
/// global [`ScopeRef`], admitting only globally scoped artifacts.
#[must_use]
pub(crate) fn parse_cell_scope(raw: &str) -> ScopeRef {
    let mut parts = raw.split('/');
    let (Some(org), Some(env), None) = (parts.next(), parts.next(), parts.next()) else {
        return ScopeRef::default();
    };
    let org = unescape_part(org);
    let env = unescape_part(env);
    if org.trim().is_empty() || env.trim().is_empty() {
        return ScopeRef::default();
    }
    ScopeRef {
        org_id: Some(org),
        environment_id: Some(env),
        ..ScopeRef::default()
    }
}

pub(crate) fn bound_scope<E: SqlEngine>(engine: &E) -> Result<Option<String>, CellError> {
    engine.query_optional(
        &format!("SELECT \"value\" FROM \"{META}\" WHERE \"key\" = ?1"),
        params!["binding:scope"],
        |row| row.get::<String>(0),
    )
}

/// The cell's authoritative [`ScopeRef`]: `explicit_scope`, which must agree
/// with any persisted `binding:scope`, or that binding. A cell bound to no
/// scope has no consumer to check definitions for, so it is refused.
pub(crate) fn effective_cell_scope<E: SqlEngine>(
    engine: &E,
    explicit_scope: Option<&str>,
) -> Result<ScopeRef, CellError> {
    let bound = bound_scope(engine)?;
    if let (Some(explicit), Some(bound_val)) = (explicit_scope, bound.as_deref())
        && explicit != bound_val
    {
        return Err(refused(format!(
            "definition install scope {explicit:?} does not match bound cell scope {bound_val:?}"
        )));
    }
    explicit_scope
        .or(bound.as_deref())
        .map(parse_cell_scope)
        .ok_or_else(|| {
            refused("definitions are checked only for a cell bound to a scope".to_owned())
        })
}

fn decode_artifacts(canonical_set: &str, label: &str) -> Result<Vec<ArtifactEnvelope>, CellError> {
    let values: Vec<serde_json::Value> = serde_json::from_str(canonical_set).map_err(|error| {
        refused(format!(
            "{label} definition set is not a JSON artifact list: {error}"
        ))
    })?;
    values
        .iter()
        .map(|value| {
            norn_checker::decode_artifact_json(value).map_err(|findings| {
                refused(format!(
                    "{label} definition artifact could not be decoded: {findings:?}"
                ))
            })
        })
        .collect()
}

/// Validate that every artifact in `canonical_set` lies in `cell_scope` and
/// that no cross-scope entity references exist, then build the cell's
/// [`EffectiveCatalog`] through its bound view.
pub(crate) fn validated_effective_catalog(
    canonical_set: &str,
    label: &str,
    cell_scope: &ScopeRef,
) -> Result<EffectiveCatalog, CellError> {
    let artifacts = scoped_artifacts(canonical_set, label, cell_scope)?;
    let catalog = ScopedView::bound(cell_scope, &artifacts, &[], &BTreeSet::new()).into_catalog();
    for artifact in &artifacts {
        let value = serde_json::to_value(artifact).map_err(CellError::Json)?;
        let Some(payload) = value.get("payload") else {
            continue;
        };
        let Some(type_name) = payload
            .get("objectType")
            .and_then(|object_type| object_type.get("name"))
            .and_then(serde_json::Value::as_str)
            .or_else(|| {
                payload
                    .get("objectKind")
                    .and_then(serde_json::Value::as_str)
            })
        else {
            continue;
        };
        match catalog.object_type_named(type_name) {
            Some(Ok(_)) => {}
            Some(Err(finding)) => {
                return Err(refused(format!(
                    "{label} effective contract for `{type_name}` is unavailable: {finding:?}"
                )));
            }
            None => {
                return Err(refused(format!(
                    "{label} effective contract for `{type_name}` is unavailable"
                )));
            }
        }
    }
    Ok(catalog)
}

fn scoped_artifacts(
    canonical_set: &str,
    label: &str,
    cell_scope: &ScopeRef,
) -> Result<Vec<ArtifactEnvelope>, CellError> {
    let artifacts = decode_artifacts(canonical_set, label)?;
    for artifact in &artifacts {
        if let Some((dim, _, _)) = norn_checker::scope_conflict(cell_scope, &artifact.scope) {
            return Err(refused(format!(
                "{label} artifact {:?} is scoped outside the cell scope ({dim})",
                artifact.artifact_id
            )));
        }
    }
    let scope_findings = check_entity_reference_scopes_all(&artifacts);
    if !scope_findings.is_empty() {
        return Err(refused(format!(
            "{label} definition set contains cross-scope entity references: {scope_findings:?}"
        )));
    }
    Ok(artifacts)
}

/// Validate the candidate set against the resolved scope and require its exact projection.
pub(crate) fn check_candidate_in_scope(
    canonical_set: &str,
    model: &Model,
    scope: &ScopeRef,
) -> Result<(), CellError> {
    bind_model(model, &scoped_artifacts(canonical_set, "candidate", scope)?)
}

/// Refuse `active` definitions recorded for another model than `model`.
pub(crate) fn check_active_model(
    model: &Model,
    active: &InstalledDefinitionSet,
) -> Result<(), CellError> {
    if active.model_hash != model.model_hash() || active.ddl_hash != model.ddl_hash() {
        return Err(CellError::SchemaMismatch {
            expected: format!("{} {}", model.ddl_hash(), model.model_hash()),
            found: format!("{} {}", active.ddl_hash, active.model_hash),
        });
    }
    Ok(())
}

/// Refuse to serve the `active` definitions unless `model` is the model they
/// recorded, the cell is bound to a scope they lie in, `model` is their
/// projection, and live seal metadata agrees with the committed active install
/// (reopen and replayed provisioning, once history verifies).
pub(crate) fn verify_active<E: SqlEngine>(
    engine: &E,
    model: &Model,
    active: &InstalledDefinitionSet,
) -> Result<(), CellError> {
    check_active_model(model, active)?;
    let scope = effective_cell_scope(engine, None)?;
    bind_model(
        model,
        &scoped_artifacts(&active.canonical_set, "active", &scope)?,
    )?;
    HostStore::read_pack_seal(engine, active)?;
    Ok(())
}

fn valid_pack_seal_policy(value: &str) -> bool {
    value.len() == 64 && value.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
}

fn verify_pack_seal_ledger<E: SqlEngine>(
    engine: &E,
    receipt: &crate::store::Receipt,
    record: &crate::export::ExportRecord,
    commit_seq: u64,
) -> Result<(), CellError> {
    let corrupt = || CellError::LedgerCorrupt {
        seq: commit_seq,
        reason: "pack seal binding disagrees with active install".to_owned(),
    };
    let ledger_rows = engine.query(
        &format!(
            "SELECT \"seq\", \"commit_seq\", \"world\", \"event\", \"prev_hash\", \"hash\" FROM \"{}\" WHERE \"seq\" >= ?1 ORDER BY \"seq\" LIMIT ?2",
            crate::system::LEDGER,
        ),
        params![
            crate::read::to_i64(receipt.body.first_event_seq, "seq")?,
            crate::read::to_i64(receipt.body.event_count, "event_count")?,
        ],
    )?;
    if ledger_rows.len() != record.entries.len() {
        return Err(corrupt());
    }
    let mut prev_hash = None::<String>;
    for (index, ((values, expected), batch_event)) in ledger_rows
        .into_iter()
        .zip(&record.entries)
        .zip(&record.batch.events)
        .enumerate()
    {
        let offset = u64::try_from(index).map_err(|_error| corrupt())?;
        let expected_seq = receipt
            .body
            .first_event_seq
            .checked_add(offset)
            .ok_or_else(corrupt)?;
        let row = crate::engine::SqlRow(values);
        let seq = crate::read::to_u64(row.get(0)?, "seq")?;
        let row_commit = crate::read::to_u64(row.get(1)?, "commit_seq")?;
        let world: String = row.get(2)?;
        let event_raw: String = row.get(3)?;
        let row_prev: String = row.get(4)?;
        let hash: String = row.get(5)?;
        let decoded = crate::payload_storage::decode_event(engine, seq, &world, &event_raw)?;
        if seq != expected_seq
            || seq != expected.seq
            || row_commit != commit_seq
            || row_commit != expected.commit_seq
            || world != receipt.body.world
            || world != expected.world
            || row_prev != expected.prev_hash
            || prev_hash.as_deref().is_some_and(|prev| prev != row_prev)
            || hash != expected.hash
            || expected.fork_pin != receipt.body.fork_pin
            || decoded != *batch_event
            || decoded != expected.event
            || crate::read::entry_hash_with_pin(
                seq,
                row_commit,
                &world,
                &decoded,
                &row_prev,
                receipt.body.fork_pin.as_ref(),
            )? != hash
        {
            return Err(corrupt());
        }
        prev_hash = Some(hash);
    }
    if prev_hash.as_deref() != Some(receipt.body.ledger_head.as_str()) {
        return Err(corrupt());
    }
    Ok(())
}

fn verify_pack_seal_record<E: SqlEngine>(
    engine: &E,
    active: &InstalledDefinitionSet,
    record: &crate::export::ExportRecord,
) -> Result<(), CellError> {
    let corrupt = || CellError::LedgerCorrupt {
        seq: active.commit_seq,
        reason: "pack seal binding disagrees with active install".to_owned(),
    };
    let install = record.definition_install.as_ref().ok_or_else(corrupt)?;
    let receipt_rows = engine.query(
        &format!(
            "SELECT \"commit_seq\", \"world\", \"idempotency_key\", \"request_hash\", \"receipt\", \"receipt_hash\" FROM \"{}\" WHERE \"commit_seq\" = ?1",
            crate::system::RECEIPT,
        ),
        params![crate::read::to_i64(active.commit_seq, "commit_seq")?],
    )?;
    let receipt = crate::read::decode_receipts(receipt_rows)?
        .into_iter()
        .find(|item| item.body.commit_seq == active.commit_seq)
        .ok_or_else(corrupt)?;
    let event = crate::store::definition_event(
        active.version,
        (active.version > 1).then_some(active.version.saturating_sub(1)),
        &active.receipt_sha256,
        &active.registry,
        &install.diff,
        install.readmission.as_ref(),
    )?;
    if record.receipt != receipt
        || receipt.body.definitions_version != active.version
        || receipt.body.first_event_seq == 0
        || receipt.body.request_hash != crate::codec::hash_json(&record.batch)?
        || !crate::quantity::install::verify_record(record, event)?
        || usize::try_from(receipt.body.event_count) != Ok(record.entries.len())
        || record.entries.len() != record.batch.events.len()
        || record.entries.is_empty()
    {
        return Err(corrupt());
    }
    verify_pack_seal_ledger(engine, &receipt, record, active.commit_seq)
}

impl<E: SqlEngine> HostStore<E> {
    /// Read the current seal fingerprint independently of historical receipts.
    /// # Errors
    /// Invalid store format or unreadable binding metadata.
    pub fn pack_seal_binding(&self) -> Result<Option<String>, CellError> {
        Self::read_binding(&self.conn, "packSealPolicy")
    }

    /// Compare live seal metadata with the hash-checked active install and its
    /// committed receipt and ledger event before reopening or installing.
    /// A missing metadata row alone cannot establish an unsealed cell.
    ///
    /// # Errors
    /// Missing, corrupt or inconsistent installation evidence.
    pub fn read_pack_seal(
        engine: &E,
        active: &InstalledDefinitionSet,
    ) -> Result<Option<String>, CellError> {
        let pin = Self::read_binding(engine, "packSealPolicy")?;
        let corrupt = || CellError::LedgerCorrupt {
            seq: active.commit_seq,
            reason: "pack seal binding disagrees with active install".to_owned(),
        };
        if pin
            .as_deref()
            .is_some_and(|value| !valid_pack_seal_policy(value))
        {
            return Err(corrupt());
        }
        let record =
            crate::export_journal::read_record(engine, active.commit_seq)?.ok_or_else(corrupt)?;
        let install = record.definition_install.as_ref().ok_or_else(corrupt)?;
        let recorded = install
            .diff
            .get("packSealPolicy")
            .map(|value| value.as_str().ok_or_else(corrupt))
            .transpose()?;
        if &install.installed != active
            || record.bindings.get("packSealPolicy") != pin.as_ref()
            || recorded != pin.as_deref()
            || ((active.version == 1 || pin.is_none())
                && install.diff.get("packSealOverride").is_some())
        {
            return Err(corrupt());
        }
        verify_pack_seal_record(engine, active, &record)?;
        Ok(pin)
    }
}

/// Pin the provisioning host's policy alongside scope in the first transaction.
/// Only trusted host admission authenticates a signature. The store prevents
/// subsequent writers from silently omitting or replacing the policy binding.
pub(crate) fn check_install_policy<E: SqlEngine>(
    engine: &E,
    input: &InstalledDefinitionInput,
    provisioning: bool,
) -> Result<(), CellError> {
    let proposed = input
        .diff
        .get("packSealPolicy")
        .map(|v| {
            v.as_str()
                .filter(|s| valid_pack_seal_policy(s))
                .ok_or_else(|| refused("invalid pack seal policy".into()))
        })
        .transpose()?;
    if (provisioning || proposed.is_none()) && input.diff.get("packSealOverride").is_some() {
        return Err(refused("unexpected pack seal override".into()));
    }
    if provisioning {
        if let Some(value) = proposed {
            engine.execute(
                &format!("INSERT INTO \"{META}\" (\"key\", \"value\") VALUES (?1, ?2)"),
                params!["binding:packSealPolicy", value],
            )?;
        }
    } else {
        let pinned = HostStore::read_binding(engine, "packSealPolicy")?;
        if pinned.as_deref() != proposed {
            return Err(refused("pack seal policy missing or changed".into()));
        }
    }
    Ok(())
}

/// Bind the cell to `scope` inside the transaction that first activates
/// definitions for it, so an activated cell is never served under another.
pub(crate) fn bind_cell_scope<E: SqlEngine>(engine: &E, scope: &str) -> Result<(), CellError> {
    if bound_scope(engine)?.is_none() {
        engine.execute(
            &format!("INSERT INTO \"{META}\" (\"key\", \"value\") VALUES (?1, ?2)"),
            params!["binding:scope", scope],
        )?;
    }
    Ok(())
}

/// Whether `name` is reserved for a kernel record type, compared as `SQLite`
/// compares table names: no tenant object type or interface may use it.
#[must_use]
pub fn is_reserved_kernel_name(name: &str) -> bool {
    norn_kernel::KernelRecordKind::from_name_ignore_ascii_case(name).is_some()
}

/// The kernel's own record types a host adds beside a tenant's definitions:
/// action-call receipts and owned-row manifests. A cell model may carry them
/// only exactly as defined here.
#[must_use]
pub fn kernel_record_types() -> Vec<ObjectTypeDef> {
    let action_call = (
        norn_kernel::ACTION_CALL_TYPE,
        &[
            "actionId",
            "actionArtifactId",
            "actionVersion",
            "effectKind",
            "actor",
            "turn",
            "transition",
            "from",
            "to",
            "ruleBinding",
        ][..],
        &[
            "object",
            "input",
            "effectiveInput",
            "derivedValues",
            "preconditionOutcomes",
            "parameterPins",
            "rowOperations",
            "trace",
        ][..],
    );
    let owned_rows = (
        norn_kernel::OWNED_ROWS_TYPE,
        &["parentType", "parentKey", "collectionId"][..],
        &["rowIds"][..],
    );
    [action_call, owned_rows]
        .into_iter()
        .map(|(name, text, json)| kernel_record_type(name, text, json))
        .collect()
}

/// The kernel's exact Function command state record type (`norn.FunctionCommand`),
/// added beside [`kernel_record_types`] when a cell installs actions that accept
/// authenticated Function receipts.
#[must_use]
pub fn function_command_record_type() -> ObjectTypeDef {
    kernel_record_type(
        crate::function_receipt::FUNCTION_COMMAND_TYPE,
        &[],
        &["state"],
    )
}

/// The kernel's exact observed-delete tombstone record type
/// (`norn.ObservedTombstone`, #3013 / #1028), added beside
/// [`kernel_record_types`] when a cell installs mappings that can apply
/// observed source deletes.
#[must_use]
pub fn observed_tombstone_record_type() -> ObjectTypeDef {
    kernel_record_type(
        norn_kernel::snapshot_observe::OBSERVED_TOMBSTONE_TYPE,
        &["objectType", "key", "at", "source", "mappingVersion"],
        &["provenance"],
    )
}

/// The kernel's exact naming-series counter record type
/// (`norn.NamingSeriesCounter`), added beside [`kernel_record_types`] when a
/// cell installs entity definitions with declared naming series.
#[must_use]
pub fn naming_series_counter_record_type() -> ObjectTypeDef {
    kernel_record_type(
        norn_kernel::NAMING_SERIES_COUNTER_TYPE,
        &[
            "objectType",
            "keyName",
            "generatedProperty",
            "tzdbVersion",
            "period",
        ],
        &["declaration", "scope", "current"],
    )
}

fn kernel_record_type(name: &str, text: &[&str], json: &[&str]) -> ObjectTypeDef {
    let typed = text
        .iter()
        .map(|id| (*id, PropertyType::Text { format: None }))
        .chain(
            json.iter()
                .map(|id| (*id, PropertyType::JsonExt { schema: None })),
        );
    ObjectTypeDef {
        immutable: false,
        name: ObjectTypeName(name.into()),
        role: None,
        description: None,
        status: ResourceStatus::default(),
        extends: None,
        implements: vec![],
        properties: typed
            .map(|(id, property_type)| nullable(id, property_type))
            .collect(),
        links: vec![],
        owned_collections: vec![],
        identity: vec![],
        invariants: vec![],
        lifecycles: vec![],
        markings: vec![],
        accounting_leg: None,
        distinct_from: vec![],
        consumption: norn_ir::ConsumptionMode::Unrestricted,
    }
}

/// The call record's property that keeps the principal inputs a pinned
/// decision resolved (PRINCIPAL-INPUT-1).
pub const PRINCIPAL_INPUTS_PROPERTY: &str = "principalInputs";

/// [`kernel_record_types`] for a cell that records principal inputs: the
/// call record also keeps [`PRINCIPAL_INPUTS_PROPERTY`]. A cell gains it with
/// the first installed set that declares principal inputs and keeps it under
/// every later revision.
#[must_use]
pub fn kernel_record_types_recording_principal_inputs() -> Vec<ObjectTypeDef> {
    let mut types = kernel_record_types();
    if let Some(call) = types
        .iter_mut()
        .find(|def| def.name.as_str() == norn_kernel::ACTION_CALL_TYPE)
    {
        call.properties.push(nullable(
            PRINCIPAL_INPUTS_PROPERTY,
            PropertyType::JsonExt { schema: None },
        ));
    }
    types
}

/// The call record's property that keeps the claim-delta digest a v2 call
/// binds: an exact retry replays it and a different delta is refused.
pub const CLAIM_DELTA_DIGEST_PROPERTY: &str = "claimDeltaDigest";

/// [`kernel_record_types_recording_principal_inputs`] for a cell that commits
/// v2 actions: the call record also keeps [`CLAIM_DELTA_DIGEST_PROPERTY`], so
/// a v2 record round-trips losslessly. A cell gains it with the first
/// installed set that commits a v2 action and keeps it under every later
/// revision. It is the last form a cell model may carry.
#[must_use]
pub fn kernel_record_types_recording_claim_deltas() -> Vec<ObjectTypeDef> {
    let mut types = kernel_record_types_recording_principal_inputs();
    if let Some(call) = types
        .iter_mut()
        .find(|def| def.name.as_str() == norn_kernel::ACTION_CALL_TYPE)
    {
        call.properties.push(nullable(
            CLAIM_DELTA_DIGEST_PROPERTY,
            PropertyType::Text { format: None },
        ));
    }
    types
}

fn nullable(id: &str, property_type: PropertyType) -> Property {
    Property {
        protected: false,
        origin: None,
        immutable_after_create: norn_ir::PropertyUpdatePolicy::Updatable,
        id: PropertyId(id.into()),
        property_type,
        description: None,
        constraints: PropertyConstraints {
            nullable: true,
            ..PropertyConstraints::default()
        },
        default: None,
        markings: vec![],
        computed: None,
        currency_field: None,
        semantic_unit: None,
    }
}

fn kernel_system_record_schemas(kind: norn_kernel::KernelRecordKind) -> Vec<ObjectTypeDef> {
    match kind {
        norn_kernel::KernelRecordKind::ActionCall => [
            kernel_record_types(),
            kernel_record_types_recording_principal_inputs(),
            kernel_record_types_recording_claim_deltas(),
        ]
        .into_iter()
        .flatten()
        .filter(|def| def.name.as_str() == norn_kernel::ACTION_CALL_TYPE)
        .collect(),
        norn_kernel::KernelRecordKind::OwnedRows => kernel_record_types()
            .into_iter()
            .filter(|def| def.name.as_str() == norn_kernel::OWNED_ROWS_TYPE)
            .collect(),
        norn_kernel::KernelRecordKind::FunctionCommand => vec![function_command_record_type()],
        norn_kernel::KernelRecordKind::ObservedTombstone => vec![observed_tombstone_record_type()],
        norn_kernel::KernelRecordKind::NamingSeriesCounter => {
            vec![naming_series_counter_record_type()]
        }
        norn_kernel::KernelRecordKind::ObservedSource
        | norn_kernel::KernelRecordKind::PendingLinks => Vec::new(),
    }
}

/// Refuse a `model` whose definitions are not those `artifacts` declare: the
/// same object types and interfaces, besides only the exact
/// [`kernel_record_types`] a host adds (or, for a cell that records principal
/// inputs, [`kernel_record_types_recording_principal_inputs`], or one that
/// commits v2 actions, [`kernel_record_types_recording_claim_deltas`]), and
/// only shared property types the
/// set declares identically. As at provisioning, a set may declare neither a
/// reserved kernel name nor a model member absent from its admitted definitions.
fn bind_model(model: &Model, artifacts: &[ArtifactEnvelope]) -> Result<(), CellError> {
    let mut extensions = Vec::new();
    let (mut objects, mut interfaces, mut properties) =
        (BTreeMap::new(), BTreeMap::new(), BTreeMap::new());
    for artifact in artifacts
        .iter()
        .filter(|a| a.kind() == ArtifactKind::Entity)
    {
        let root = serde_json::to_value(artifact.payload.to_json_value())
            .and_then(serde_json::from_value::<EntityRoot>)
            .map_err(CellError::Json)?;
        let declared = match &root {
            EntityRoot::V2(root) => Some(root.object_type.name.as_str()),
            EntityRoot::V2Interface(root) => Some(root.interface.name.as_str()),
            EntityRoot::V1(root) => Some(root.object_kind.as_str()),
            EntityRoot::V2PropertyTypes(_)
            | EntityRoot::V2Extension(_)
            | EntityRoot::V2Markings(_) => None,
        };
        if let Some(name) = declared.filter(|name| is_reserved_kernel_name(name)) {
            return Err(refused(format!(
                "{:?} declares {name:?}, a name reserved for kernel records",
                artifact.artifact_id
            )));
        }
        match root {
            EntityRoot::V2(root) => {
                objects.insert(root.object_type.name.0.clone(), root.object_type);
            }
            EntityRoot::V2Interface(root) => {
                interfaces.insert(root.interface.name.0.clone(), root.interface);
            }
            EntityRoot::V2PropertyTypes(root) => properties.extend(
                root.property_types
                    .into_iter()
                    .map(|def| (def.name.0.clone(), def)),
            ),
            EntityRoot::V2Extension(root) => extensions.push(root.object_type_extension),
            EntityRoot::V2Markings(_) | EntityRoot::V1(_) => {}
        }
    }
    Model::apply_extensions(objects.values_mut(), extensions)?;
    let system: Vec<ObjectTypeDef> = norn_kernel::KernelRecordKind::ALL
        .iter()
        .copied()
        .flat_map(kernel_system_record_schemas)
        .collect();
    let modelled: BTreeMap<_, _> = model
        .object_types()
        .filter(|def| !system.contains(def))
        .map(|def| (def.name.0.clone(), def.clone()))
        .collect();
    let model_interfaces: BTreeMap<_, _> = model
        .interfaces()
        .map(|def| (def.name.0.clone(), def.clone()))
        .collect();
    let foreign_property = model
        .property_types()
        .iter()
        .any(|def| properties.get(def.name.as_str()) != Some(def));
    if modelled != objects || model_interfaces != interfaces || foreign_property {
        return Err(CellError::DefinitionReceiptInvalid(
            "the candidate model is not the projection of its checked definition set".to_owned(),
        ));
    }
    Ok(())
}

impl<E: SqlEngine> HostStore<E> {
    /// Check a definition candidate against the current version and live
    /// values, under the cell's bound scope, returning the exact version/layout
    /// preview installation would retain. This performs SQL reads only.
    ///
    /// # Errors
    /// A version conflict, a cell bound to no scope, a model that is not the
    /// projection of its definition set, unsafe live-data migration, or store error.
    pub fn check_definitions(
        &self,
        candidate_model: &Model,
        input: &InstalledDefinitionInput,
        expected_version: Option<u64>,
    ) -> Result<InstalledDefinitionSet, CellError> {
        self.check_definitions_inner(candidate_model, input, expected_version, None)
    }

    /// Like [`Self::check_definitions`], additionally checking every artifact
    /// in `input.canonical_set` against the explicit cell `scope`.
    ///
    /// # Errors
    /// A version conflict, scope violation, unsafe live-data migration, or store error.
    pub fn check_definitions_in_scope(
        &self,
        candidate_model: &Model,
        input: &InstalledDefinitionInput,
        expected_version: Option<u64>,
        scope: &str,
    ) -> Result<InstalledDefinitionSet, CellError> {
        self.check_definitions_inner(candidate_model, input, expected_version, Some(scope))
    }
}

#[cfg(all(test, feature = "native"))]
mod tests {
    use norn_ir::ObjectTypeDef;

    use crate::engine::{NativeEngine, SqlEngine, SqlValue};
    use crate::error::CellError;
    use crate::model::Model;
    use crate::store::{HostStore, InstalledDefinitionInput, StoreOptions};

    type TestResult = Result<(), Box<dyn std::error::Error>>;

    fn item_model_and_set() -> Result<(Model, String), Box<dyn std::error::Error>> {
        let def: ObjectTypeDef = serde_json::from_str(
            r#"{"name":"defs.Item","properties":[{"id":"code","type":{"kind":"text"}}],"identity":[{"name":"primary","properties":["code"]}]}"#,
        )?;
        let set = r#"[{"artifactId":"defs.Item.entity","dependencies":[],"irVersion":"0.1","kind":"entity","lifecycle":"active","name":"defs.Item","namespace":"defs","payload":{"entityVersion":"2.0","objectType":{"identity":[{"name":"primary","properties":["code"]}],"links":[],"name":"defs.Item","properties":[{"id":"code","type":{"kind":"text"}}]}},"provenance":{"source":"authoring_sdk"},"scope":{"environmentId":"dev","orgId":"org_demo"},"version":"1.0.0"}]"#;
        Ok((Model::from_definitions(&[def], &[])?, set.to_owned()))
    }

    fn def_input(
        canonical_set: String,
        diff: serde_json::Value,
        installed_at: u64,
    ) -> InstalledDefinitionInput {
        InstalledDefinitionInput {
            canonical_set,
            registry: Vec::new(),
            receipt_sha256: "a".repeat(64),
            admission_receipt: None,
            readmission: None,
            diff,
            installed_at,
            layout: None,
        }
    }

    #[test]
    fn pack_seal_binding_verifies_committed_receipt_and_rejects_forged_journal() -> TestResult {
        let dir = tempfile::tempdir()?;
        let (model, set) = item_model_and_set()?;
        let pin = "a".repeat(64);
        for bad_diff in [
            serde_json::json!({"packSealPolicy": "A".repeat(64)}),
            serde_json::json!({"packSealPolicy": pin, "packSealOverride": {"reason": "x"}}),
            serde_json::json!({"packSealOverride": {"reason": "x"}}),
        ] {
            let err = HostStore::provision_definitions(
                NativeEngine::open_in_memory()?,
                model.clone(),
                &def_input(set.clone(), bad_diff, 1),
                "org_demo/dev",
            );
            assert!(matches!(err, Err(CellError::DefinitionMigrationRefused(_))));
        }

        let path = dir.path().join("sealed.sqlite");
        let mut store = HostStore::provision_definitions(
            NativeEngine::open(&path, StoreOptions::default())?,
            model.clone(),
            &def_input(set.clone(), serde_json::json!({"packSealPolicy": pin}), 1),
            "org_demo/dev",
        )?;
        let active = store
            .read()
            .installed_definitions(None)?
            .ok_or("missing active definitions")?;
        let mut forged = store
            .export_record(active.commit_seq)?
            .ok_or("missing export record")?;
        let raw = NativeEngine::open(&path, StoreOptions::default())?;
        raw.definition_writes(|| {
            raw.execute(
                r#"DELETE FROM "_norn_meta" WHERE "key" = 'binding:packSealPolicy'"#,
                &[],
            )
        })?;
        assert!(matches!(
            HostStore::open(&path, model.clone(), StoreOptions::default()),
            Err(CellError::LedgerCorrupt { .. })
        ));

        forged.bindings.remove("packSealPolicy");
        if let Some(install) = forged.definition_install.as_mut()
            && let Some(diff) = install.diff.as_object_mut()
        {
            diff.remove("packSealPolicy");
        }
        let forged_hash = forged.hash()?;
        let forged_json = serde_json::to_string(&forged)?;
        raw.definition_writes(|| {
            raw.execute(
                r#"UPDATE "_norn_export_journal" SET "hash" = ?1, "record" = ?2 WHERE "commit_seq" = ?3"#,
                &[
                    SqlValue::Text(forged_hash),
                    SqlValue::Text(forged_json),
                    SqlValue::Integer(1),
                ],
            )
        })?;
        assert!(matches!(
            HostStore::read_pack_seal(&raw, &active),
            Err(CellError::LedgerCorrupt { .. })
        ));
        assert!(matches!(
            HostStore::open(&path, model.clone(), StoreOptions::default()),
            Err(CellError::LedgerCorrupt { .. })
        ));
        let unsealed_install = store.install_definitions(
            model,
            def_input(set, serde_json::json!({}), 2),
            Some(1),
            "org_demo/dev",
        );
        assert!(matches!(
            unsealed_install,
            Err(CellError::LedgerCorrupt { .. })
        ));
        Ok(())
    }
}
