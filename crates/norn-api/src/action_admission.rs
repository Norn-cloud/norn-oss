//! Load pinned action writers only from the shared verified retained set, and
//! register the kernel's own action types in a cell model before provisioning.
use crate::{refusal::Refusal, scope::CellScope};
use norn_cell::InstalledDefinitionSet;
use norn_ir::{ActionRoot, ArtifactEnvelope, ArtifactKind, JsonValue, RuleRoot, RuntimeValue};
use norn_kernel::{ActionSliceExtensions, DecisionBinding, SynchronousRule};
use std::collections::{BTreeMap, BTreeSet};

/// Add kernel-owned receipt and owned-row schemas before provisioning the store.
/// Preserves business definitions, interfaces, laws and binding indexes.
/// # Errors
/// Tenant declarations using SQLite-equivalent reserved names or invalid models refuse.
pub fn prepare_action_model(model: &norn_cell::Model) -> Result<norn_cell::Model, Refusal> {
    prepare(model, Serving::ACTIONS)
}

/// Whether a cell's stored model serves `norn.ObservedTombstone` records.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ObservedTombstone {
    /// No tombstone record type is registered in the stored model.
    Absent,
    /// `norn.ObservedTombstone` is registered for mapping deletes.
    Served,
}

/// Whether a cell's stored model serves `norn.NamingSeriesCounter` records.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NamingSeriesCounters {
    /// No naming-series counter record type is registered in the stored model.
    Absent,
    /// `norn.NamingSeriesCounter` is registered for declared naming series.
    Served,
}

/// What a cell's stored model serves, which the model of every later
/// revision keeps (DEFS-REOPEN-1).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Serving {
    action_records: ActionRecords,
    pub function_commands: bool,
    /// The kernel's `norn.ObservedTombstone` record type for mapping deletes.
    pub observed_tombstone: ObservedTombstone,
    /// The kernel's `norn.NamingSeriesCounter` record type for naming series.
    pub naming_series_counters: NamingSeriesCounters,
}

/// The action receipt and owned-row types registered in the stored model.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ActionRecords {
    Absent,
    Standard,
    PrincipalInputs,
    ClaimDeltas,
}

impl ActionRecords {
    const fn served(principal_inputs: bool) -> Self {
        if principal_inputs {
            Self::PrincipalInputs
        } else {
            Self::Standard
        }
    }

    const fn claiming(self, claim_deltas: bool) -> Self {
        if claim_deltas {
            Self::ClaimDeltas
        } else {
            self
        }
    }
}

impl Serving {
    /// A cell that serves actions and has recorded no principal inputs.
    pub const ACTIONS: Self = Self {
        action_records: ActionRecords::Standard,
        function_commands: false,
        observed_tombstone: ObservedTombstone::Absent,
        naming_series_counters: NamingSeriesCounters::Absent,
    };

    /// Whether this model serves the kernel's action receipt and owned-row types.
    #[must_use]
    pub const fn serves_actions(self) -> bool {
        !matches!(self.action_records, ActionRecords::Absent)
    }

    /// Whether receipt rows already record `principalInputs`. Future revisions
    /// keep the column so a rollback never orphans stored values.
    #[must_use]
    pub const fn records_principal_inputs(self) -> bool {
        matches!(
            self.action_records,
            ActionRecords::PrincipalInputs | ActionRecords::ClaimDeltas
        )
    }

    /// Whether receipt rows already record a v2 call's `claimDeltaDigest`.
    #[must_use]
    pub const fn records_claim_deltas(self) -> bool {
        matches!(self.action_records, ActionRecords::ClaimDeltas)
    }

    /// Whether this model serves `norn.ObservedTombstone`.
    #[must_use]
    pub const fn serves_observed_tombstone(self) -> bool {
        matches!(self.observed_tombstone, ObservedTombstone::Served)
    }

    /// Whether this model serves `norn.NamingSeriesCounter`.
    #[must_use]
    pub const fn serves_naming_series_counters(self) -> bool {
        matches!(self.naming_series_counters, NamingSeriesCounters::Served)
    }

    /// What `model` serves.
    #[must_use]
    pub fn of(model: &norn_cell::Model) -> Self {
        let call_record = model
            .object_types()
            .find(|declared| declared.name.as_str() == norn_kernel::ACTION_CALL_TYPE);
        let has_tombstone = model.object_types().any(|declared| {
            declared.name.as_str() == norn_kernel::snapshot_observe::OBSERVED_TOMBSTONE_TYPE
        });
        let has_naming_series = model
            .object_types()
            .any(|declared| declared.name.as_str() == norn_kernel::NAMING_SERIES_COUNTER_TYPE);
        Self {
            action_records: call_record.map_or(ActionRecords::Absent, |record| {
                let has = |id: &str| record.properties.iter().any(|p| p.id.as_str() == id);
                ActionRecords::served(has(norn_cell::PRINCIPAL_INPUTS_PROPERTY))
                    .claiming(has(norn_cell::CLAIM_DELTA_DIGEST_PROPERTY))
            }),
            function_commands: model.object_types().any(|declared| {
                declared.name.as_str() == norn_cell::function_receipt::FUNCTION_COMMAND_TYPE
            }),
            observed_tombstone: if has_tombstone {
                ObservedTombstone::Served
            } else {
                ObservedTombstone::Absent
            },
            naming_series_counters: if has_naming_series {
                NamingSeriesCounters::Served
            } else {
                NamingSeriesCounters::Absent
            },
        }
    }
}

impl<E: norn_cell::engine::SqlEngine> crate::host::DevHost<E> {
    /// What this host's open cell serves. A host that installs a revision
    /// builds its candidate model from this, so the column a cell already
    /// records is kept (DEFS-REOPEN-1).
    /// # Errors
    /// The cell is fenced or its lock is poisoned.
    pub fn serving(&self) -> Result<Serving, Refusal> {
        Ok(Serving::of(self.cell()?.store().model()))
    }
}

/// [`prepare_action_model`] for the definitions `artifacts`. When a decide
/// rule of the set declares principal inputs (PRINCIPAL-INPUT-1) the
/// call record also keeps `principalInputs`. A set that declares none is
/// served exactly the model [`prepare_action_model`] gives it, so its ledger
/// does not change.
/// # Errors
/// As [`prepare_action_model`].
pub fn prepare_action_model_for(
    model: &norn_cell::Model,
    artifacts: &[ArtifactEnvelope],
) -> Result<norn_cell::Model, Refusal> {
    prepare_action_model_keeping(model, artifacts, Serving::ACTIONS)
}

/// [`prepare_action_model_for`], keeping the call record's `principalInputs`
/// when `keep` says the cell already records it.
/// # Errors
/// As [`prepare_action_model`].
pub fn prepare_action_model_keeping(
    model: &norn_cell::Model,
    artifacts: &[ArtifactEnvelope],
    kept: Serving,
) -> Result<norn_cell::Model, Refusal> {
    let action_records = ActionRecords::served(
        declares_principal_inputs(artifacts) || kept.records_principal_inputs(),
    )
    .claiming(declares_v2_actions(artifacts) || kept.records_claim_deltas());
    let observed_tombstone = if declares_mappings(artifacts) {
        ObservedTombstone::Served
    } else {
        kept.observed_tombstone
    };
    let naming_series_counters = if declares_naming_series(model) {
        NamingSeriesCounters::Served
    } else {
        kept.naming_series_counters
    };
    prepare(
        model,
        Serving {
            action_records,
            function_commands: accepts_function_receipts(artifacts) || kept.function_commands,
            observed_tombstone,
            naming_series_counters,
        },
    )
}

pub fn prepare_action_model_installed(
    model: &norn_cell::Model,
    artifacts: &[ArtifactEnvelope],
    model_hash: &str,
) -> Result<norn_cell::Model, Refusal> {
    let principal = declares_principal_inputs(artifacts);
    let function = accepts_function_receipts(artifacts);
    let tombstone = declares_mappings(artifacts);
    let v2 = declares_v2_actions(artifacts);
    let series = declares_naming_series(model);
    for (observed_tombstone, claims) in [
        (tombstone, v2),
        (!tombstone, v2),
        (tombstone, !v2),
        (!tombstone, !v2),
    ] {
        for naming_series in [series, !series] {
            for (principal, function) in [
                (principal, function),
                (true, function),
                (principal, true),
                (true, true),
                (principal, false),
                (true, false),
            ] {
                let candidate = prepare(
                    model,
                    Serving {
                        action_records: ActionRecords::served(principal).claiming(claims),
                        function_commands: function,
                        observed_tombstone: if observed_tombstone {
                            ObservedTombstone::Served
                        } else {
                            ObservedTombstone::Absent
                        },
                        naming_series_counters: if naming_series {
                            NamingSeriesCounters::Served
                        } else {
                            NamingSeriesCounters::Absent
                        },
                    },
                )?;
                if candidate.model_hash() == model_hash {
                    return Ok(candidate);
                }
            }
        }
    }
    Err(Refusal::host(format!(
        "no served model of the retained set has the recorded model hash {model_hash}"
    )))
}

#[must_use]
pub fn gains_function_commands(stored: Serving, candidate: &norn_cell::Model) -> bool {
    !stored.function_commands && Serving::of(candidate).function_commands
}

/// Whether any action accepts a Function receipt: a v1 `fire_transition`
/// effect program or a v2 declaration with `acceptReceipt`.
#[must_use]
pub fn accepts_function_receipts(artifacts: &[ArtifactEnvelope]) -> bool {
    artifacts.iter().any(|artifact| {
        let payload = artifact.payload.to_json_value();
        let program = member(Some(&payload), "effectProgram");
        let sync = member(Some(&payload), "synchronousRule");
        let fires = member(program, "kind").and_then(JsonValue::as_string);
        let v1 = fires == Some("fire_transition") && accepts(program);
        let is_v2 = program.is_none_or(|v| matches!(v, JsonValue::Null))
            && sync.is_none_or(|v| matches!(v, JsonValue::Null));
        let v2 = member(member(Some(&payload), "extensions"), "norn.v2/1.0.0");
        let v2_accepts = is_v2 && accepts(member(v2, "action"));
        artifact.kind() == ArtifactKind::Action && (v1 || v2_accepts)
    })
}

fn member<'v>(value: Option<&'v JsonValue>, key: &str) -> Option<&'v JsonValue> {
    value.and_then(JsonValue::as_object)?.get(key)
}

fn accepts(declaration: Option<&JsonValue>) -> bool {
    member(declaration, "acceptReceipt").is_some_and(|accept| accept.as_object().is_some())
}

fn declares_mappings(artifacts: &[ArtifactEnvelope]) -> bool {
    artifacts
        .iter()
        .any(|artifact| artifact.kind() == ArtifactKind::Mapping)
}

fn declares_naming_series(model: &norn_cell::Model) -> bool {
    model
        .object_types()
        .any(|ty| ty.identity.iter().any(|key| key.naming_series.is_some()))
}

fn declares_v2_actions(artifacts: &[ArtifactEnvelope]) -> bool {
    artifacts.iter().any(|artifact| {
        artifact.kind() == ArtifactKind::Action
            && artifact
                .payload
                .to_json_value()
                .as_object()
                .and_then(|payload| payload.get("extensions")?.as_object())
                .and_then(|ext| ext.get(norn_kernel::action_commit::v2_exec::V2_EXTENSION))
                .and_then(norn_ir::JsonValue::as_object)
                .is_some_and(|ext| ext.contains_key("action"))
    })
}

fn declares_principal_inputs(artifacts: &[ArtifactEnvelope]) -> bool {
    artifacts.iter().any(|artifact| {
        artifact.kind() == ArtifactKind::Rule
            && matches!(
                artifact.payload.to_json_value().as_object().and_then(|payload| payload.get("principalInputs")),
                Some(norn_ir::JsonValue::Array(inputs)) if !inputs.is_empty()
            )
    })
}

fn prepare(model: &norn_cell::Model, serving: Serving) -> Result<norn_cell::Model, Refusal> {
    let mut snapshot = model.definitions_snapshot();
    let declared = snapshot.object_types.iter().map(|ty| ty.name.as_str());
    if declared
        .chain(snapshot.interfaces.iter().map(|ty| ty.name.as_str()))
        .any(norn_cell::is_reserved_kernel_name)
    {
        return Err(Refusal::invalid("reserved kernel object type"));
    }
    snapshot
        .object_types
        .extend(if serving.records_claim_deltas() {
            norn_cell::kernel_record_types_recording_claim_deltas()
        } else if serving.records_principal_inputs() {
            norn_cell::kernel_record_types_recording_principal_inputs()
        } else {
            norn_cell::kernel_record_types()
        });
    if serving.function_commands {
        snapshot
            .object_types
            .push(norn_cell::function_command_record_type());
    }
    if serving.serves_observed_tombstone() {
        snapshot
            .object_types
            .push(norn_cell::observed_tombstone_record_type());
    }
    if serving.serves_naming_series_counters() {
        snapshot
            .object_types
            .push(norn_cell::naming_series_counter_record_type());
    }
    norn_cell::Model::from_snapshot(&snapshot).map_err(Refusal::host)
}

/// The admitted actions of a verified retained set and their pinned writers.
pub(crate) struct RetainedActions {
    pub(crate) actions: Vec<(ArtifactEnvelope, ActionRoot)>,
    pub(crate) rules: Vec<SynchronousRule>,
    /// ACTOR-INDEPENDENT-1: the transitions the retained actions guard.
    pub(crate) guards: Vec<norn_kernel::TransitionGuard>,
    /// APPROVAL-REVISION-1: each action's definition digest, by action id.
    digests: BTreeMap<String, String>,
    /// The definitions v2 actions commit under.
    pub(crate) v2: norn_kernel::action_commit::v2_exec::V2Policy,
    /// Effective contracts also bind the serving model, including its laws.
    effective_digests: std::sync::Mutex<BTreeMap<String, BTreeMap<String, String>>>,
}
/// The expression profile and type environment the retained admission
/// receipt pins, which every retained writer is admitted under.
fn retained_binding(set: &InstalledDefinitionSet) -> Result<DecisionBinding, Refusal> {
    let receipt: serde_json::Value = serde_json::from_str(
        set.admission_receipt
            .as_deref()
            .ok_or_else(|| Refusal::host("missing retained receipt"))?,
    )
    .map_err(Refusal::host)?;
    Ok(DecisionBinding {
        profile_id: receipt
            .get("exprProfile")
            .and_then(serde_json::Value::as_str)
            .ok_or_else(|| Refusal::host("missing expression profile"))?
            .into(),
        environment_hash: receipt
            .pointer("/typeEnv/sha256")
            .and_then(serde_json::Value::as_str)
            .ok_or_else(|| Refusal::host("missing type environment"))?
            .into(),
    })
}

impl RetainedActions {
    pub(crate) fn load(set: &InstalledDefinitionSet, scope: &CellScope) -> Result<Self, Refusal> {
        crate::routes::admit_retained(set, scope)?;
        let RuntimeValue::Array(sources) =
            RuntimeValue::from_json_text(&set.canonical_set).map_err(Refusal::host)?
        else {
            return Err(Refusal::host("retained set is not an array"));
        };
        let artifacts = sources
            .iter()
            .map(norn_ir::runtime::decode)
            .collect::<Result<Vec<ArtifactEnvelope>, _>>()
            .map_err(Refusal::host)?;
        let mut actions = Vec::new();
        let mut action_sources = BTreeMap::new();
        let mut roots = BTreeMap::new();
        let mut identities = BTreeSet::new();
        for (artifact, source) in artifacts.iter().zip(&sources) {
            let source = source
                .get("payload")
                .ok_or_else(|| Refusal::host("missing payload"))?;
            match artifact.kind() {
                ArtifactKind::Action => {
                    let action: ActionRoot =
                        norn_ir::runtime::decode(source).map_err(Refusal::host)?;
                    if !identities.insert(action.action_id.clone()) {
                        return Err(Refusal::host("ambiguous retained action identity"));
                    }
                    action_sources.insert(action.action_id.clone(), source);
                    actions.push((artifact.clone(), action));
                }
                ArtifactKind::Rule => {
                    let root: RuleRoot = norn_ir::runtime::decode(source).map_err(Refusal::host)?;
                    if roots.insert(artifact.artifact_id.clone(), root).is_some() {
                        return Err(Refusal::host("ambiguous retained writer identity"));
                    }
                }
                ArtifactKind::Entity
                | ArtifactKind::Relation
                | ArtifactKind::Connector
                | ArtifactKind::Widget
                | ArtifactKind::Customization
                | ArtifactKind::Setting
                | ArtifactKind::BusinessPack
                | ArtifactKind::Policy
                | ArtifactKind::Derived
                | ArtifactKind::SourceSchema
                | ArtifactKind::Mapping
                | ArtifactKind::Law
                | ArtifactKind::DefinedConcept
                | ArtifactKind::Labels
                | ArtifactKind::Model => {}
            }
        }
        let binding = retained_binding(set)?;
        let extensions =
            ActionSliceExtensions::from_artifacts(&artifacts).map_err(Refusal::host)?;
        let mut rules = Vec::new();
        let digests = action_digests(&actions, &action_sources, &artifacts, &sources, &roots)?;
        let mut loaded = BTreeSet::new();
        for (_, action) in &actions {
            let Some(pin) = &action.synchronous_rule else {
                continue;
            };
            if !loaded.insert((pin.artifact_id.clone(), pin.version.clone())) {
                continue;
            }
            let writer = artifacts
                .iter()
                .find(|artifact| {
                    artifact.artifact_id == pin.artifact_id && artifact.version == pin.version
                })
                .ok_or_else(|| Refusal::host("missing pinned writer"))?;
            let root = roots
                .get(&writer.artifact_id)
                .ok_or_else(|| Refusal::host("missing writer graph"))?;
            let helpers = helper_closure(writer, &artifacts, &roots)?;
            rules.push(
                SynchronousRule::admit(pin.clone(), root, &helpers, binding.clone())
                    .map_err(Refusal::host)?
                    .with_slice_extensions(extensions.clone()),
            );
        }
        Ok(Self {
            guards: norn_kernel::transition_guards(actions.iter().map(|(_, action)| action)),
            actions,
            rules,
            digests,
            v2: norn_kernel::action_commit::v2_exec::V2Policy::from_artifacts(&artifacts)
                .map_err(Refusal::host)?,
            effective_digests: std::sync::Mutex::default(),
        })
    }

    /// APPROVAL-REVISION-1: the digest of `action_id`'s definition as this
    /// revision retains it: the action's payload, and its pinned writer's
    /// with the writer's helper closure. An approval binds to it, so an
    /// approval of a call never executes under a changed action.
    pub(crate) fn digest(&self, action_id: &str) -> Option<&str> {
        self.digests.get(action_id).map(String::as_str)
    }
}
/// APPROVAL-REVISION-1: each retained action's definition digest, by action
/// id: its payload, and its pinned writer's payload with the writer's helper
/// closure.
fn action_digests(
    actions: &[(ArtifactEnvelope, ActionRoot)],
    action_sources: &BTreeMap<String, &RuntimeValue>,
    artifacts: &[ArtifactEnvelope],
    sources: &[RuntimeValue],
    roots: &BTreeMap<String, RuleRoot>,
) -> Result<BTreeMap<String, String>, Refusal> {
    let mut digests = BTreeMap::new();
    for (_, action) in actions {
        let writer = match &action.synchronous_rule {
            Some(pin) => {
                let (index, writer) = artifacts
                    .iter()
                    .enumerate()
                    .find(|(_, artifact)| {
                        artifact.artifact_id == pin.artifact_id && artifact.version == pin.version
                    })
                    .ok_or_else(|| Refusal::host("missing pinned writer"))?;
                let source = sources
                    .get(index)
                    .and_then(|source| source.get("payload"))
                    .ok_or_else(|| Refusal::host("missing payload"))?;
                Some((source, helper_closure(writer, artifacts, roots)?))
            }
            None => None,
        };
        let digest = norn_ir::canonical::domain_hash_hex(
            b"norn.approval.action/1\0",
            &(action_sources.get(&action.action_id), &writer),
        )
        .map_err(Refusal::host)?;
        digests.insert(action.action_id.clone(), digest);
    }
    Ok(digests)
}
fn helper_closure(
    writer: &ArtifactEnvelope,
    artifacts: &[ArtifactEnvelope],
    roots: &BTreeMap<String, RuleRoot>,
) -> Result<BTreeMap<String, RuleRoot>, Refusal> {
    let mut helpers = BTreeMap::new();
    let mut pending = vec![writer];
    while let Some(current) = pending.pop() {
        for pin in current
            .dependencies
            .iter()
            .filter(|pin| pin.kind == ArtifactKind::Rule)
        {
            let artifact = artifacts
                .iter()
                .find(|artifact| {
                    artifact.artifact_id == pin.artifact_id
                        && pin.version.as_deref() == Some(artifact.version.as_str())
                })
                .ok_or_else(|| Refusal::host("missing exact helper dependency"))?;
            if !helpers.contains_key(&pin.artifact_id) {
                let root = roots
                    .get(&pin.artifact_id)
                    .ok_or_else(|| Refusal::host("missing helper graph"))?;
                helpers.insert(pin.artifact_id.clone(), root.clone());
                pending.push(artifact);
            }
        }
    }
    Ok(helpers)
}

/// APPROVAL-REVISION-1: the digest an approval or automation authority binds
/// to: the action's retained definition (its payload, its pinned writer and
/// the writer's helpers) and its effective write contract over `model`: the
/// declaration of every object type it may write (with the types they extend,
/// so a changed default that changes the written facts changes the digest),
/// the interfaces and property types those declarations draw on, and the
/// governing laws of each written type. An action whose writes are not
/// statically known (a synchronous writer) binds every object type.
///
/// # Errors
/// A host failure: a retained action without a digest, an unreadable law.
pub(crate) fn effective_digest(
    admitted: &RetainedActions,
    action: &ActionRoot,
    model: &norn_cell::Model,
    catalog: &norn_kernel::TypeCatalog<'_>,
) -> Result<String, Refusal> {
    let mut cached = admitted.effective_digests.lock().map_err(Refusal::host)?;
    let model_hash = model.model_hash();
    if let Some(digest) = cached
        .get(model_hash)
        .and_then(|actions| actions.get(&action.action_id))
    {
        return Ok(digest.clone());
    }
    let digest = hash_effective_contract(admitted, action, model, catalog)?;
    cached
        .entry(model_hash.to_owned())
        .or_default()
        .insert(action.action_id.clone(), digest.clone());
    Ok(digest)
}

fn hash_effective_contract(
    admitted: &RetainedActions,
    action: &ActionRoot,
    model: &norn_cell::Model,
    catalog: &norn_kernel::TypeCatalog<'_>,
) -> Result<String, Refusal> {
    let definition = admitted
        .digest(&action.action_id)
        .ok_or_else(|| Refusal::host("a retained action has no digest"))?;
    let every = action.synchronous_rule.is_some()
        || (action.writes.is_empty() && action.effect_program.is_some());
    let mut written: BTreeSet<String> = action
        .writes
        .iter()
        .map(|write| write.entity_kind.clone())
        .chain(action.create_links.iter().flat_map(|link| {
            std::iter::once(link.target_type.clone()).chain(
                link.source
                    .as_ref()
                    .map(|source| source.object_type.clone()),
            )
        }))
        .collect();
    let types: BTreeMap<_, _> = model
        .object_types()
        .map(|ty| (ty.name.as_str(), ty))
        .collect();
    if every {
        written.extend(types.keys().copied().map(str::to_owned));
    }
    let mut pending: Vec<String> = written.iter().cloned().collect();
    while let Some(name) = pending.pop() {
        if let Some(parent) = types.get(name.as_str()).and_then(|t| t.extends.as_ref())
            && written.insert(parent.as_str().to_owned())
        {
            pending.push(parent.as_str().to_owned());
        }
    }
    let mut declarations = Vec::new();
    let mut laws = Vec::new();
    for name in &written {
        let declaration = types.get(name.as_str()).copied();
        declarations.push((name, declaration));
        if declaration.is_some() {
            let governing = catalog
                .governing_laws(&norn_ir::ObjectTypeName(name.clone()))
                .map_err(|error| Refusal::host(format!("{error:?}")))?;
            laws.push((name, governing));
        }
    }
    let interfaces: Vec<_> = model.interfaces().collect();
    norn_ir::canonical::domain_hash_hex(
        b"norn.approval.action/2\0",
        &(
            definition,
            declarations,
            interfaces,
            model.property_types(),
            laws,
        ),
    )
    .map_err(Refusal::host)
}

/// Target version as of `receipt` (written row by type lineage, else `version_as_of`, S5b).
pub(crate) fn target_version<E: norn_cell::engine::SqlEngine>(
    store: &norn_cell::CellStore<E>,
    receipt: &norn_cell::Receipt,
    record: &norn_kernel::ActionCallRecord,
) -> Result<u64, Refusal> {
    let ty = record.object.object_type.as_str();
    let model = store.model();
    if let Some(row) = receipt.body.written.iter().find(|r| {
        r.key == record.object.key
            && (r.object_type == ty
                || model.is_a(&r.object_type, ty)
                || model.is_a(ty, &r.object_type))
    }) {
        return Ok(row.version);
    }
    store
        .read()
        .version_as_of(
            norn_cell::MAIN_WORLD,
            ty,
            &record.object.key,
            receipt.body.commit_seq,
        )
        .map_err(Refusal::host)
}

#[cfg(test)]
mod tests {
    use super::*;
    use norn_checker::entity_scopes::ScopedView;
    use norn_checker::{
        CheckReceipt, CheckedArtifactSet, EntityArtifactSetContext, ReceiptSources,
        check_artifact_set_with_receipt,
    };
    use norn_ir::ResourceLimitProfile;
    use serde_json::{Value, json};

    type TestResult = Result<(), Box<dyn std::error::Error>>;

    fn envelope(id: &str, kind: &str, scope: &Value, payload: &Value) -> ArtifactEnvelope {
        serde_json::from_value(json!({
            "irVersion": "0.1", "artifactId": id, "kind": kind, "namespace": "retail", "name": id,
            "version": "1.0.0", "lifecycle": "draft", "scope": scope, "dependencies": [],
            "provenance": { "source": "authoring_sdk" }, "payload": payload
        }))
        .expect("artifact envelope")
    }

    /// A broader writer of a narrower extension's property, as a set admitted
    /// before scoped admission retains it.
    fn legacy_set() -> Vec<ArtifactEnvelope> {
        let sku = json!({"entityVersion":"2.0","objectType":{"name":"retail.Sku","properties":[{"id":"sku_code","type":{"kind":"text"}}],"identity":[{"name":"primary","properties":["sku_code"]}]}});
        let extension = json!({"entityVersion":"2.0","objectTypeExtension":{"namespace":"acme","target":"retail.Sku","properties":[{"id":"acme__secret_tag","type":{"kind":"text"},"constraints":{"nullable":true}}]}});
        let writer = json!({"actionId":"retail.write_secret","scopeRequired":["orgId","environmentId"],"idempotent":true,"ledgered":true,"inputSchema":{"type":"object","properties":{"sku_code":{"type":"string"},"acme__secret_tag":{"type":"string"}},"required":["sku_code"],"additionalProperties":false},"outputSchema":{"type":"object","properties":{},"additionalProperties":false},"effectProgram":{"kind":"upsert_input_object","objectKind":"retail.Sku","objectIdField":"sku_code","entityArtifactId":"retail.Sku.entity","entityArtifactVersion":"1.0.0"},"writes":[{"entityKind":"retail.Sku","change":"created"},{"entityKind":"retail.Sku","change":"modified"}]});
        vec![
            envelope("retail.Sku.entity", "entity", &json!({}), &sku),
            envelope(
                "acme.SkuExt.entity",
                "entity",
                &json!({"orgId":"org_demo","environmentId":"dev"}),
                &extension,
            ),
            envelope(
                "retail.write_secret",
                "action",
                &json!({"orgId":"org_demo"}),
                &writer,
            ),
        ]
    }

    fn values(
        artifacts: &[ArtifactEnvelope],
    ) -> Result<Vec<RuntimeValue>, Box<dyn std::error::Error>> {
        artifacts
            .iter()
            .map(|a| RuntimeValue::from_json(serde_json::to_value(a)?).map_err(Into::into))
            .collect()
    }

    /// `verify_retained` accepts `artifacts` under `receipt`, yet they supply no actions.
    fn assert_no_actions(receipt: &CheckReceipt, artifacts: &[ArtifactEnvelope]) -> TestResult {
        let installed = norn_cell::InstalledDefinitionSet {
            version: 1,
            receipt_sha256: receipt.content_sha256()?,
            admission_receipt: Some(String::from_utf8(receipt.canonical_json()?)?),
            canonical_set: String::from_utf8(norn_ir::canonical::canonical_json_of(artifacts)?)?,
            registry: Vec::new(),
            model_hash: String::new(),
            ddl_hash: String::new(),
            installed_at: 1,
            commit_seq: 1,
            layout: None,
            layout_revision: 0,
        };
        let scope = CellScope {
            org_id: "org_demo".to_owned(),
            environment_id: "dev".to_owned(),
        };
        crate::routes::verify_retained(&installed, &scope)
            .map_err(|refusal| format!("{refusal:?}"))?;
        let refused = format!(
            "{:?}",
            RetainedActions::load(&installed, &scope)
                .err()
                .ok_or("actions loaded")?
        );
        assert!(
            refused.contains("no longer pass scoped admission"),
            "{refused}"
        );
        Ok(())
    }

    fn check_split(
        candidates: &[ArtifactEnvelope],
        base: &[ArtifactEnvelope],
    ) -> Result<CheckedArtifactSet, Box<dyn std::error::Error>> {
        let registry = BTreeSet::new();
        let context = EntityArtifactSetContext {
            registry: &registry,
            base,
            tenant: None,
        };
        let sources = ReceiptSources::new(&values(candidates)?, &values(base)?)?;
        Ok(check_artifact_set_with_receipt(
            &sources,
            &context,
            &ResourceLimitProfile::norn_limits_v1(),
        )?)
    }

    #[test]
    fn a_retained_candidate_the_scoped_checks_refuse_supplies_no_actions() -> TestResult {
        let artifacts = legacy_set();
        let (candidates, base) = (
            [artifacts[1].clone(), artifacts[2].clone()],
            [artifacts[0].clone()],
        );
        let checked = check_split(&candidates, &base)?;
        assert!(!checked.receipt.admitted, "{:#?}", checked.diagnostics);
        let mut legacy = checked.receipt;
        legacy.admitted = true;
        legacy.diagnostics.count = 0;
        legacy.diagnostics.errors = 0;
        let whole_set = ScopedView::of(&artifacts[1], &candidates, &base, &BTreeSet::new())
            .receipt_env(&ResourceLimitProfile::norn_limits_v1())
            .map_err(|errors| format!("{errors:?}"))?;
        legacy.type_env = Some(whole_set.reference()?);
        assert_no_actions(&legacy, &artifacts)
    }

    #[test]
    fn a_retained_base_action_the_scoped_checks_refuse_supplies_no_actions() -> TestResult {
        let artifacts = legacy_set();
        let checked = check_split(
            &[artifacts[1].clone()],
            &[artifacts[0].clone(), artifacts[2].clone()],
        )?;
        assert!(checked.receipt.admitted, "{:#?}", checked.diagnostics);
        assert_no_actions(&checked.receipt, &artifacts)
    }

    fn call_record_properties(model: &norn_cell::Model) -> Vec<String> {
        model
            .object_types()
            .find(|ty| ty.name.as_str() == norn_kernel::ACTION_CALL_TYPE)
            .map_or_default(|ty| ty.properties.iter().map(|p| p.id.0.clone()).collect())
    }

    fn rule(payload: &Value) -> ArtifactEnvelope {
        envelope(
            "document.review.rule",
            "rule",
            &json!({"orgId": "org_demo", "environmentId": "dev"}),
            payload,
        )
    }

    /// PRINCIPAL-INPUT-1 & DEFS-REOPEN-1: principal inputs, installed-hash reopen, and observed tombstone.
    #[test]
    fn serving_model_variants_preserve_principal_inputs_and_observed_tombstone() {
        let model = norn_cell::Model::from_definitions(&[], &[]).expect("model");
        let plain_model = prepare_action_model(&model).expect("served model");
        let plain = call_record_properties(&plain_model);
        assert!(!Serving::of(&model).serves_actions());
        assert_eq!(Serving::of(&plain_model), Serving::ACTIONS);
        assert!(!plain.iter().any(|id| id == "principalInputs"));
        assert!(!plain_model.has_type(norn_kernel::snapshot_observe::OBSERVED_TOMBSTONE_TYPE));

        let undeclared = [rule(&json!({"ruleId": "document.review"}))];
        let same = prepare_action_model_for(&model, &undeclared).expect("served model");
        assert_eq!(call_record_properties(&same), plain);

        let declared = rule(
            &json!({"ruleId":"document.review","principalInputs":[{"name":"isReviewer","kind":{"holdsRole":{"role":"reviewer","at":"resource"}}}]}),
        );
        let recorded = prepare_action_model_for(&model, &[declared]).expect("served model");
        let want = Serving {
            action_records: ActionRecords::PrincipalInputs,
            function_commands: false,
            observed_tombstone: ObservedTombstone::Absent,
            naming_series_counters: NamingSeriesCounters::Absent,
        };
        assert_eq!(Serving::of(&recorded), want);
        let props = call_record_properties(&recorded);
        assert_eq!(props.last().map(String::as_str), Some("principalInputs"));
        assert_eq!(props.split_last().map(|(_, r)| r), Some(plain.as_slice()));

        assert_eq!(
            prepare_action_model_installed(&model, &[], plain_model.model_hash())
                .expect("recorded")
                .model_hash(),
            plain_model.model_hash()
        );
        assert!(prepare_action_model_installed(&model, &[], "unrecorded").is_err());

        let keep = Serving {
            action_records: ActionRecords::PrincipalInputs,
            ..Serving::ACTIONS
        };
        let kept = prepare_action_model_keeping(&model, &undeclared, keep).expect("served model");
        assert!(Serving::of(&kept).records_principal_inputs());
        let dropped =
            prepare_action_model_keeping(&model, &undeclared, Serving::ACTIONS).expect("served");
        assert_eq!(dropped.model_hash(), plain_model.model_hash());
        assert_ne!(kept.model_hash(), plain_model.model_hash());

        let map_body = json!({"mappingVersion":"1.0","source":{"schemaId":"demo.source","version":"1.0.0","sha256":"0000000000000000000000000000000000000000000000000000000000000000"},"maps":[]});
        let mapping = envelope("demo.items.mapping", "mapping", &json!({}), &map_body);
        let with_mapping =
            prepare_action_model_for(&model, std::slice::from_ref(&mapping)).expect("mapped");
        assert!(with_mapping.has_type(norn_kernel::snapshot_observe::OBSERVED_TOMBSTONE_TYPE));
        assert!(Serving::of(&with_mapping).serves_observed_tombstone());
        for expected in [&plain_model, &with_mapping] {
            let reopened = prepare_action_model_installed(
                &model,
                std::slice::from_ref(&mapping),
                expected.model_hash(),
            )
            .expect("reopen");
            assert_eq!(reopened.model_hash(), expected.model_hash());
        }
    }
}
