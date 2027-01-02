use std::collections::{BTreeMap, BTreeSet};

use norn_checker::EffectiveCatalog;
use norn_checker::entity_scopes::{ScopedView, check_entity_reference_scopes_all};
use norn_ir::Keyed as _;
use norn_ir::{
    ArtifactEnvelope, ArtifactKind, EntityRoot, ObjectTypeDef, ObjectTypeName, Property,
    PropertyConstraints, PropertyId, PropertyType, ResourceStatus, ScopeRef,
};

use crate::engine::{SqlEngine, params};
use crate::error::CellError;
use crate::model::Model;
use crate::store::{HostStore, InstalledDefinitionInput, InstalledDefinitionSet};
use crate::system::META;

pub const PRINCIPAL_INPUTS_PROPERTY: &str = "principalInputs";
pub const CLAIM_DELTA_DIGEST_PROPERTY: &str = "claimDeltaDigest";

fn refused(reason: String) -> CellError {
    CellError::DefinitionMigrationRefused(reason)
}

fn unescape_part(part: &str) -> String {
    let (mut out, mut rest) = (String::with_capacity(part.len()), part);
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

#[must_use]
pub(crate) fn parse_cell_scope(raw: &str) -> ScopeRef {
    let mut parts = raw.split('/');
    let (Some(org), Some(env), None) = (parts.next(), parts.next(), parts.next()) else {
        return ScopeRef::default();
    };
    let (org, env) = (unescape_part(org), unescape_part(env));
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
        &format!("SELECT \"value\" FROM \"{META}\" WHERE \"key\"=?1"),
        params!["binding:scope"],
        |r| r.get::<String>(0),
    )
}

pub(crate) fn effective_cell_scope<E: SqlEngine>(
    engine: &E,
    explicit: Option<&str>,
) -> Result<ScopeRef, CellError> {
    let bound = bound_scope(engine)?;
    if let (Some(e), Some(b)) = (explicit, bound.as_deref())
        && e != b
    {
        return Err(refused(format!(
            "definition install scope {e:?} does not match bound cell scope {b:?}"
        )));
    }
    explicit
        .or(bound.as_deref())
        .map(parse_cell_scope)
        .ok_or_else(|| {
            refused("definitions are checked only for a cell bound to a scope".to_owned())
        })
}

pub(crate) fn scoped_artifacts(
    canonical_set: &str,
    label: &str,
    cell_scope: &ScopeRef,
) -> Result<Vec<ArtifactEnvelope>, CellError> {
    let values: Vec<serde_json::Value> = serde_json::from_str(canonical_set).map_err(|e| {
        refused(format!(
            "{label} definition set is not a JSON artifact list: {e}"
        ))
    })?;
    let artifacts: Vec<ArtifactEnvelope> = values
        .into_iter()
        .map(|v| {
            norn_checker::decode_artifact_json_owned(v).map_err(|f| {
                refused(format!(
                    "{label} definition artifact could not be decoded: {f:?}"
                ))
            })
        })
        .collect::<Result<_, _>>()?;
    for a in &artifacts {
        if let Some((dim, _, _)) = norn_checker::scope_conflict(cell_scope, &a.scope) {
            return Err(refused(format!(
                "{label} artifact {:?} is scoped outside the cell scope ({dim})",
                a.artifact_id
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

pub(crate) fn validated_effective_catalog(
    artifacts: &[ArtifactEnvelope],
    label: &str,
    cell_scope: &ScopeRef,
) -> Result<EffectiveCatalog, CellError> {
    let catalog = ScopedView::bound(cell_scope, artifacts, &[], &BTreeSet::new()).into_catalog();
    for artifact in artifacts {
        let payload = artifact.payload.as_object_map();
        let Some(ty) = payload
            .get("objectType")
            .and_then(|object| object.as_object()?.get("name")?.as_str())
            .or_else(|| payload.get("objectKind")?.as_str())
        else {
            continue;
        };
        match catalog.object_type_named(ty) {
            Some(Ok(_)) => {}
            Some(Err(f)) => {
                return Err(refused(format!(
                    "{label} effective contract for `{ty}` is unavailable: {f:?}"
                )));
            }
            None => {
                return Err(refused(format!(
                    "{label} effective contract for `{ty}` is unavailable"
                )));
            }
        }
    }
    Ok(catalog)
}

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

#[derive(Debug)]
pub(crate) struct ActiveProjection {
    pub(crate) canonical: std::sync::Arc<str>,
    restricted_to: Option<ScopeRef>,
}

impl ActiveProjection {
    fn accepts(&self, canonical: &str, scope: &ScopeRef) -> bool {
        self.canonical.as_ref() == canonical
            && self
                .restricted_to
                .as_ref()
                .is_none_or(|bound| bound == scope)
    }
}

pub(crate) fn open_active<E: SqlEngine>(
    engine: &E,
    model: &Model,
    active: &InstalledDefinitionSet,
) -> Result<Option<Model>, CellError> {
    check_active_model(model, active)?;
    let scope = effective_cell_scope(engine, None)?;
    let cache = model.active_projection();
    if cache
        .get()
        .is_some_and(|known| known.accepts(&active.canonical_set, &scope))
    {
        verify_install(engine, active)?;
        return Ok(None);
    }
    let artifacts = scoped_artifacts(&active.canonical_set, "active", &scope)?;
    bind_model(model, &artifacts)?;
    verify_install(engine, active)?;
    let updated = model.marked_as_installed(active)?;
    if updated.is_none() {
        cache.get_or_init(|| ActiveProjection {
            canonical: active.canonical_set.as_str().into(),
            restricted_to: artifacts
                .iter()
                .any(|a| a.scope != ScopeRef::default())
                .then_some(scope),
        });
    }
    Ok(updated)
}

fn verify_install<E: SqlEngine>(
    engine: &E,
    active: &InstalledDefinitionSet,
) -> Result<(), CellError> {
    HostStore::read_pack_seal(engine, active)?;
    if let Some(receipt) = active.admission_receipt.as_deref() {
        crate::store::verify_admission_receipt(receipt, &active.receipt_sha256)?;
    }
    Ok(())
}

pub(crate) fn verify_active<E: SqlEngine>(
    engine: &E,
    model: &Model,
    active: &InstalledDefinitionSet,
) -> Result<(), CellError> {
    check_active_model(model, active)?;
    bind_model(
        model,
        &scoped_artifacts(
            &active.canonical_set,
            "active",
            &effective_cell_scope(engine, None)?,
        )?,
    )?;
    verify_install(engine, active)
}

fn valid_binding_digest(v: &str) -> bool {
    v.len() == 64 && v.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
}

impl<E: SqlEngine> HostStore<E> {
    pub const SOURCE_BINDING: &str = "enterpriseSource";

    pub fn enterprise_pack_seal(binding: &str) -> Result<String, CellError> {
        if !valid_binding_digest(binding) {
            return Err(refused("invalid enterprise source binding".into()));
        }
        Ok(norn_ir::canonical::domain_hash_hex(
            b"norn.pack-seal.policy/enterprise-source/v1\0",
            binding,
        )?)
    }

    fn sealed_source(diff: &serde_json::Value) -> Result<Option<&str>, CellError> {
        let Some(value) = diff.get(Self::SOURCE_BINDING) else {
            return Ok(None);
        };
        let binding = value
            .as_str()
            .ok_or_else(|| refused("invalid enterprise source binding".into()))?;
        let expected = Self::enterprise_pack_seal(binding)?;
        if diff
            .get("packSealPolicy")
            .and_then(serde_json::Value::as_str)
            != Some(expected.as_str())
            || diff.get("packSealOverride").is_some()
        {
            return Err(refused(
                "enterprise source requires its dedicated pack seal".into(),
            ));
        }
        Ok(Some(binding))
    }

    pub fn pack_seal_binding(&self) -> Result<Option<String>, CellError> {
        Self::read_binding(&self.conn, "packSealPolicy")
    }

    pub fn read_pack_seal(
        engine: &E,
        active: &InstalledDefinitionSet,
    ) -> Result<Option<String>, CellError> {
        let pin = Self::read_binding(engine, "packSealPolicy")?;
        let corrupt = || CellError::LedgerCorrupt {
            seq: active.commit_seq,
            reason: "pack seal binding disagrees with active install".to_owned(),
        };
        if active.version == 0
            || active.commit_seq == 0
            || pin.as_deref().is_some_and(|v| !valid_binding_digest(v))
        {
            return Err(corrupt());
        }
        let rec =
            crate::export_journal::read_record(engine, active.commit_seq)?.ok_or_else(corrupt)?;
        let inst = rec.definition_install.as_ref().ok_or_else(corrupt)?;
        let source_corrupt = || CellError::LedgerCorrupt {
            seq: active.commit_seq,
            reason: "enterprise source binding disagrees with active install".into(),
        };
        let marker = Self::read_binding(engine, Self::SOURCE_BINDING)?;
        let source = Self::sealed_source(&inst.diff).map_err(|_error| source_corrupt())?;
        if marker.as_ref() != rec.bindings.get(Self::SOURCE_BINDING) || source != marker.as_deref()
        {
            return Err(source_corrupt());
        }
        let recorded = inst
            .diff
            .get("packSealPolicy")
            .map(|v| v.as_str().ok_or_else(corrupt))
            .transpose()?;
        if &inst.installed != active
            || rec.bindings.get("packSealPolicy") != pin.as_ref()
            || recorded != pin.as_deref()
            || ((active.version <= 1 || pin.is_none())
                && inst.diff.get("packSealOverride").is_some())
            || rec.receipt.body.definitions_version != active.version
            || rec.receipt.body.first_event_seq == 0
            || rec.receipt.body.request_hash != crate::codec::hash_json(&rec.batch)?
            || rec.entries.is_empty()
            || rec.entries.len() != rec.batch.events.len()
        {
            return Err(corrupt());
        }
        Ok(pin)
    }

    pub fn check_definitions(
        &self,
        candidate: &Model,
        input: &InstalledDefinitionInput,
        expected: Option<u64>,
    ) -> Result<InstalledDefinitionSet, CellError> {
        self.check_definitions_inner(candidate, input, expected, None)
    }

    pub fn check_definitions_in_scope(
        &self,
        candidate: &Model,
        input: &InstalledDefinitionInput,
        expected: Option<u64>,
        scope: &str,
    ) -> Result<InstalledDefinitionSet, CellError> {
        self.check_definitions_inner(candidate, input, expected, Some(scope))
    }
}

pub(crate) fn check_install_policy<E: SqlEngine>(
    engine: &E,
    input: &InstalledDefinitionInput,
    provisioning: bool,
) -> Result<(), CellError> {
    let seal = input
        .diff
        .get("packSealPolicy")
        .map(|v| {
            v.as_str()
                .filter(|s| valid_binding_digest(s))
                .ok_or_else(|| refused("invalid pack seal policy".into()))
        })
        .transpose()?;
    if (provisioning || seal.is_none()) && input.diff.get("packSealOverride").is_some() {
        return Err(refused("unexpected pack seal override".into()));
    }
    let source = HostStore::<E>::sealed_source(&input.diff)?;
    for (key, label, proposed) in [
        ("packSealPolicy", "pack seal policy", seal),
        (
            HostStore::<E>::SOURCE_BINDING,
            "enterprise source binding",
            source,
        ),
    ] {
        if provisioning {
            if let Some(value) = proposed {
                engine.execute(
                    &format!("INSERT INTO \"{META}\" (\"key\",\"value\") VALUES (?1,?2)"),
                    params![format!("binding:{key}"), value],
                )?;
            }
        } else if HostStore::read_binding(engine, key)?.as_deref() != proposed {
            return Err(refused(format!("{label} missing or changed")));
        }
    }
    Ok(())
}

pub(crate) fn bind_cell_scope<E: SqlEngine>(engine: &E, scope: &str) -> Result<(), CellError> {
    if bound_scope(engine)?.is_none() {
        engine.execute(
            &format!("INSERT INTO \"{META}\" (\"key\",\"value\") VALUES (?1,?2)"),
            params!["binding:scope", scope],
        )?;
    }
    Ok(())
}

#[must_use]
pub fn is_reserved_kernel_name(name: &str) -> bool {
    norn_kernel::KernelRecordKind::from_name_ignore_ascii_case(name).is_some()
}

fn kernel_record_type(name: &str, text: &[&str], json: &[&str]) -> ObjectTypeDef {
    let mk = |id: &str, property_type: PropertyType| Property {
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
        personal: None,
    };
    let properties = text
        .iter()
        .map(|id| mk(id, PropertyType::Text { format: None }))
        .chain(
            json.iter()
                .map(|id| mk(id, PropertyType::JsonExt { schema: None })),
        )
        .collect();
    ObjectTypeDef {
        immutable: false,
        concept_id: None,
        name: ObjectTypeName(name.into()),
        role: None,
        description: None,
        status: ResourceStatus::default(),
        extends: None,
        implements: vec![],
        properties,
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

#[must_use]
pub fn kernel_record_types() -> Vec<ObjectTypeDef> {
    vec![
        kernel_record_type(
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
            ],
            &[
                "object",
                "input",
                "effectiveInput",
                "derivedValues",
                "preconditionOutcomes",
                "parameterPins",
                "rowOperations",
                "trace",
            ],
        ),
        kernel_record_type(
            norn_kernel::OWNED_ROWS_TYPE,
            &["parentType", "parentKey", "collectionId"],
            &["rowIds"],
        ),
    ]
}

#[must_use]
pub fn function_command_record_type() -> ObjectTypeDef {
    kernel_record_type(
        crate::function_receipt::FUNCTION_COMMAND_TYPE,
        &[],
        &["state"],
    )
}
pub(crate) const OBSERVED_TOMBSTONE_TYPE: &str = "norn.ObservedTombstone";

#[must_use]
pub fn observed_tombstone_record_type() -> ObjectTypeDef {
    kernel_record_type(
        OBSERVED_TOMBSTONE_TYPE,
        &["objectType", "key", "at", "source", "mappingVersion"],
        &["provenance"],
    )
}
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

fn push_action_call_prop(
    mut types: Vec<ObjectTypeDef>,
    id: &str,
    property_type: PropertyType,
) -> Vec<ObjectTypeDef> {
    if let Some(call) = types
        .iter_mut()
        .find(|d| d.name.as_str() == norn_kernel::ACTION_CALL_TYPE)
    {
        call.properties.push(Property {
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
            personal: None,
        });
    }
    types
}

#[must_use]
pub fn kernel_record_types_recording_principal_inputs() -> Vec<ObjectTypeDef> {
    push_action_call_prop(
        kernel_record_types(),
        PRINCIPAL_INPUTS_PROPERTY,
        PropertyType::JsonExt { schema: None },
    )
}
#[must_use]
pub fn kernel_record_types_recording_claim_deltas() -> Vec<ObjectTypeDef> {
    push_action_call_prop(
        kernel_record_types_recording_principal_inputs(),
        CLAIM_DELTA_DIGEST_PROPERTY,
        PropertyType::Text { format: None },
    )
}

pub(crate) fn bind_model(model: &Model, artifacts: &[ArtifactEnvelope]) -> Result<(), CellError> {
    let (mut extensions, mut objects, mut interfaces, mut properties) = (
        Vec::new(),
        BTreeMap::new(),
        BTreeMap::new(),
        BTreeMap::new(),
    );
    for a in artifacts
        .iter()
        .filter(|a| a.kind() == ArtifactKind::Entity)
    {
        let root = serde_json::to_value(a.payload.to_json_value())
            .and_then(serde_json::from_value::<EntityRoot>)
            .map_err(CellError::Json)?;
        let declared = match &root {
            EntityRoot::V2(r) => Some(r.object_type.name.as_str()),
            EntityRoot::V2Interface(r) => Some(r.interface.name.as_str()),
            EntityRoot::V2PropertyTypes(_)
            | EntityRoot::V2Extension(_)
            | EntityRoot::V2Markings(_) => None,
        };
        if let Some(name) = declared.filter(|n| is_reserved_kernel_name(n)) {
            return Err(refused(format!(
                "{:?} declares {name:?}, a name reserved for kernel records",
                a.artifact_id
            )));
        }
        match root {
            EntityRoot::V2(r) => {
                objects.insert(r.object_type.name.0.clone(), r.object_type);
            }
            EntityRoot::V2Interface(r) => {
                interfaces.insert(r.interface.name.0.clone(), r.interface);
            }
            EntityRoot::V2PropertyTypes(r) => {
                properties.extend(r.property_types.into_iter().map(|d| (d.name.0.clone(), d)));
            }
            EntityRoot::V2Extension(r) => extensions.push(r.object_type_extension),
            EntityRoot::V2Markings(_) => {}
        }
    }
    Model::apply_extensions(objects.values_mut(), extensions)?;
    let system: Vec<ObjectTypeDef> = kernel_record_types()
        .into_iter()
        .chain(kernel_record_types_recording_principal_inputs())
        .chain(kernel_record_types_recording_claim_deltas())
        .chain([
            function_command_record_type(),
            observed_tombstone_record_type(),
            naming_series_counter_record_type(),
        ])
        .collect();
    let modelled: BTreeMap<_, _> = model
        .object_types()
        .filter(|d| !system.contains(d))
        .map(|d| (d.name.0.clone(), d.clone()))
        .keyed();
    let model_ifaces: BTreeMap<_, _> = model
        .interfaces()
        .map(|d| (d.name.0.clone(), d.clone()))
        .keyed();
    let expected_aggs =
        norn_kernel::action_commit::v2_exec::V2Policy::derived_aggregates_of(artifacts)
            .map_err(CellError::DefinitionReceiptInvalid)?;
    let expected_revs = norn_kernel::action_commit::v2_exec::V2Policy::reversals_of(artifacts)
        .map_err(CellError::DefinitionReceiptInvalid)?;
    if modelled != objects
        || model_ifaces != interfaces
        || model
            .property_types()
            .iter()
            .any(|d| properties.get(d.name.as_str()) != Some(d))
        || model.derived_aggregates() != expected_aggs.as_slice()
        || model.reversals() != expected_revs.as_slice()
    {
        return Err(CellError::DefinitionReceiptInvalid(
            "the candidate model is not the projection of its checked definition set".to_owned(),
        ));
    }
    Ok(())
}
