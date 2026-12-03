//! the declared entity read policies of a cell's active definitions,
//! decided on the hosted (Durable Object and Rivet) and dev hosts by the same
//! kernel PDP the local cell's policy follows.
//!
//! A definitions revision may declare `norn.read` rules in its `policy`
//! artifacts (the `AccessIR` form). Every such rule, narrowed to `norn.read`,
//! and every generic entitlement rule (expanded over the admitted
//! type/action catalog, which holds `norn.read` for every business type, as
//! `norn-authz` lowers it) is compiled against the Cedar schema projected
//! from the served model. An object type one of them names is *governed*:
//! the declared rules replace the host's unconditional read permit for it, as
//! the `AccessIR` conjunct of the PDP's AND rule. The host's own grant table
//! stays the capability conjunct.
//!
//! - A row is decided by the full rules over the row's projected scalar
//!   values ([`row_attributes`]); a value of another shape is left out, so a
//!   condition on it never holds. Relation predicates compile as the PDP
//!   lowers them; the hosts verify no `represents` identity for a principal
//!   and carry no link values, so a relation predicate never holds here.
//! - A collection gate is decided by the same rules with every condition on
//!   the row (resource and relation conditions) left out: the caller may read
//!   some row. Each row is then decided on its own, so a row the caller may
//!   not read is absent, never counted.
//! - A whole-type answer (an aggregate, a compact bucket, an action's type
//!   read) is decided by the full rules over no row values
//!   ([`DeclaredReads::unconditional`]): it holds only when no row condition
//!   is needed.
//! - The hosts verify no entitlement snapshot, so a generic entitlement rule
//!   never holds: its types are denied to everyone.
//! - The only principal attribute the hosts verify is `id`, the caller's
//!   subject. Rules that read any other do not compile.
//!
//! Any failure fails closed: definitions that cannot be read, rules that do
//! not compile ([`ReadsState`] holds the reason) and every evaluation error
//! deny the read.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::{Arc, Mutex, RwLock};

use norn_api::host::DevHost;
use norn_cell::engine::SqlEngine;
use norn_ir::access::{AccessCondition, AccessIr, AccessRule, PolicyRoot, SLICE_READ_ACTION};
use norn_ir::{
    ArtifactEnvelope, ArtifactKind, IrVersion01, ObjectTypeDef, RuntimeObject, RuntimeValue,
};
use norn_kernel::authz::{
    self, AccessRequest, ActorKind, AttrValue, AuthzSchema, Binding, CapabilityGrant, Pdp,
    ResourceInput, ScopeKey, UnboundProfile, VerifiedPrincipal,
};
use norn_projections::{CedarAttribute, CedarPrincipalAttribute};

use crate::policy::{Caller, READ_ACTION, capability_name};
use crate::seed::SeedError;

/// The resource attribute a row request carries so the policy decides it as
/// that row, never as its collection. It is not an identifier a property can
/// take, and it never reaches the PDP.
pub const ROW_MARKER: &str = "norn.row";

/// The resource attribute a collection gate carries when its id is not its
/// type (a question's gate names the question): the policy decides it as the
/// collection, and each row the question reads is then decided on its own.
pub const COLLECTION_MARKER: &str = "norn.collection";

/// The resource attributes of a question's collection gate.
#[must_use]
pub fn collection_attributes() -> BTreeMap<String, AttrValue> {
    BTreeMap::from([(COLLECTION_MARKER.to_owned(), AttrValue::Bool(true))])
}

/// The one principal attribute the hosts verify: the caller's subject id.
const PRINCIPAL_ID: &str = "id";

/// The principal attribute the PDP fills from its entitlement snapshot.
const ENTITLEMENT_KINDS: &str = "entitlement_kinds";

/// The PDPs kept per compiled policy; past this many they are rebuilt.
const KEPT_PDPS: usize = 256;

/// A row's values as the resource attributes of its read request: every
/// string, boolean and integer value, and [`ROW_MARKER`]. The policy keeps
/// only the values its projected schema types the same way.
#[must_use]
pub fn row_attributes(values: &RuntimeObject) -> BTreeMap<String, AttrValue> {
    let mut attributes: BTreeMap<String, AttrValue> = values
        .iter()
        .filter_map(|(name, value)| Some((name.clone(), scalar(value)?)))
        .collect();
    attributes.insert(ROW_MARKER.to_owned(), AttrValue::Bool(true));
    attributes
}

fn scalar(value: &RuntimeValue) -> Option<AttrValue> {
    match value {
        RuntimeValue::String(text) => Some(AttrValue::String(text.clone())),
        RuntimeValue::Bool(flag) => Some(AttrValue::Bool(*flag)),
        RuntimeValue::Number(number) => number.to_string().parse().ok().map(AttrValue::Long),
        RuntimeValue::Null | RuntimeValue::Array(_) | RuntimeValue::Object(_) => None,
    }
}

/// What a read request asks about.
#[derive(Debug, Clone, Copy)]
pub enum ReadStage<'a> {
    /// A collection gate: conditions on the row are left to the row gate.
    Collection,
    /// One row (or every row at once), with its values.
    Row(&'a BTreeMap<String, AttrValue>),
}

/// One compiled rule set and what its requests carry.
struct Stage {
    base: Pdp,
    /// Whether the rules read the principal's `id`.
    principal_id: bool,
    /// The projected scalar attributes of each resource type.
    attributes: BTreeMap<String, BTreeMap<String, CedarAttribute>>,
}

impl Stage {
    fn compile(types: &[ObjectTypeDef], documents: &[AccessIr]) -> Result<Self, SeedError> {
        let plain = norn_projections::project_cedar_schema(types, &[], &[]);
        let principal = authz::infer_principal_attributes(documents, &plain)
            .map_err(|error| SeedError(format!("declared read policy: {error}")))?;
        if let Some((name, _)) = principal.iter().find(|(name, kind)| {
            !matches!(
                (name.as_str(), kind),
                (PRINCIPAL_ID, CedarPrincipalAttribute::String)
                    | (ENTITLEMENT_KINDS, CedarPrincipalAttribute::StringSet)
            )
        }) {
            return Err(SeedError(format!(
                "declared read policy: principal attribute {name:?} is not one this host verifies; only `{PRINCIPAL_ID}` (the caller's subject id) is"
            )));
        }
        let projection = norn_projections::project_cedar_schema_with_principal_attributes(
            types,
            &[],
            &[],
            &principal,
        );
        let host = norn_projections::project_host_access_schema(types);
        let schema =
            AuthzSchema::from_projected_cedarschema_fragments(&[&projection.schema, &host])
                .map_err(|error| SeedError(format!("declared read schema: {error}")))?;
        let compiled = authz::compile_all_projected(&schema, documents, &projection)
            .map_err(|error| SeedError(format!("declared read policy: {error}")))?;
        let base = Pdp::new(compiled, &[])
            .map_err(|error| SeedError(format!("declared read policy: {error}")))?;
        let attributes = projection
            .attributes
            .into_iter()
            .map(|(object_type, attributes)| {
                let scalar = attributes
                    .into_iter()
                    .filter(|(_, kind)| {
                        matches!(
                            kind,
                            CedarAttribute::Bool | CedarAttribute::Long | CedarAttribute::String
                        )
                    })
                    .collect();
                (object_type, scalar)
            })
            .collect();
        Ok(Self {
            base,
            principal_id: principal.contains_key(PRINCIPAL_ID),
            attributes,
        })
    }

    /// The row's values this stage's schema types the same way.
    fn values(
        &self,
        object_type: &str,
        values: &BTreeMap<String, AttrValue>,
    ) -> BTreeMap<String, AttrValue> {
        let Some(projected) = self.attributes.get(object_type) else {
            return BTreeMap::new();
        };
        values
            .iter()
            .filter(|(name, value)| {
                matches!(
                    (projected.get(name.as_str()), value),
                    (Some(CedarAttribute::String), AttrValue::String(_))
                        | (Some(CedarAttribute::Bool), AttrValue::Bool(_))
                        | (Some(CedarAttribute::Long), AttrValue::Long(_))
                )
            })
            .map(|(name, value)| (name.clone(), value.clone()))
            .collect()
    }
}

/// The compiled rules of both stages.
struct Compiled {
    rows: Stage,
    collection: Stage,
}

/// The PDP of one stage, slice-mode flag, subject and scope.
type PdpKey = (bool, bool, String, ScopeKey);

/// The declared read rules of one definitions revision.
pub struct DeclaredReads {
    /// The object types the declared read or slice-read rules govern.
    governed: BTreeSet<String>,
    /// `None` when no direct `norn.read` rule is declared.
    compiled: Option<Compiled>,
    /// `None` when no direct `norn.read` or `norn.read.slice` rule is declared.
    slice_compiled: Option<Compiled>,
    /// Each subject's PDP per stage: the stage's rules and a grant of every
    /// read capability (the host's grant table decides the capability).
    pdps: Mutex<BTreeMap<PdpKey, Arc<Pdp>>>,
}

impl std::fmt::Debug for DeclaredReads {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("DeclaredReads")
            .field("governed", &self.governed)
            .finish_non_exhaustive()
    }
}

/// Whether a condition reads the row (its values or its links).
const fn reads_row(condition: &AccessCondition) -> bool {
    match condition {
        AccessCondition::Resource(_) | AccessCondition::Rel(_) => true,
        AccessCondition::Role(_)
        | AccessCondition::Context(_)
        | AccessCondition::Marking(_)
        | AccessCondition::Entitlement(_) => false,
    }
}

impl DeclaredReads {
    /// No declared rule: every type keeps the host's own read policy.
    #[must_use]
    pub fn none() -> Self {
        Self {
            governed: BTreeSet::new(),
            compiled: None,
            slice_compiled: None,
            pdps: Mutex::default(),
        }
    }

    /// Compile the declared read (`norn.read`) and purpose-scoped slice-read
    /// (`norn.read.slice`) rules of `artifacts` against the served model's
    /// `types`. A rule naming a type the model does not serve governs nothing
    /// here.
    ///
    /// # Errors
    /// A policy artifact does not decode, or the rules do not compile.
    pub fn compile(
        types: &[ObjectTypeDef],
        artifacts: &[ArtifactEnvelope],
    ) -> Result<Self, SeedError> {
        let modeled: BTreeSet<&str> = types.iter().map(|ty| ty.name.as_str()).collect();
        let mut governed = BTreeSet::new();
        let mut documents = Vec::new();
        let mut slice_documents = Vec::new();
        for artifact in artifacts {
            if artifact.kind() != ArtifactKind::Policy {
                continue;
            }
            let root: PolicyRoot = serde_json::to_value(artifact.payload.to_json_value())
                .and_then(serde_json::from_value)
                .map_err(|error| SeedError(format!("{}: {error}", artifact.artifact_id)))?;
            let PolicyRoot::Access(access) = root else {
                continue;
            };
            let direct_rules: Vec<AccessRule> = access
                .rules
                .iter()
                .filter(|rule| rule.actions.iter().any(|action| action == READ_ACTION))
                .filter(|rule| modeled.contains(rule.resource_type.as_str()))
                .map(|rule| AccessRule {
                    actions: vec![READ_ACTION.to_owned()],
                    ..rule.clone()
                })
                .collect();
            let slice_rules: Vec<AccessRule> = access
                .rules
                .iter()
                .filter(|rule| {
                    rule.actions
                        .iter()
                        .any(|action| action == READ_ACTION || action == SLICE_READ_ACTION)
                })
                .filter(|rule| modeled.contains(rule.resource_type.as_str()))
                .map(|rule| AccessRule {
                    actions: vec![READ_ACTION.to_owned()],
                    ..rule.clone()
                })
                .collect();
            if direct_rules.is_empty() && slice_rules.is_empty() && access.generic_rules.is_empty()
            {
                continue;
            }
            governed.extend(
                slice_rules
                    .iter()
                    .map(|rule| rule.resource_type.as_str().to_owned()),
            );
            if !access.generic_rules.is_empty() {
                // The catalog generic rules expand over: every business type.
                governed.extend(
                    modeled
                        .iter()
                        .filter(|name| !name.starts_with("norn."))
                        .map(|name| (*name).to_owned()),
                );
            }
            if !direct_rules.is_empty() || !access.generic_rules.is_empty() {
                documents.push(AccessIr {
                    access_version: IrVersion01::V0_1,
                    // Length-prefixed, so no two artifacts share a policy id.
                    policy_id: format!(
                        "read:{}:{}",
                        artifact.artifact_id.len(),
                        artifact.artifact_id
                    ),
                    rules: direct_rules,
                    generic_rules: access.generic_rules.clone(),
                    principal_catalog: Vec::new(),
                    extensions: None,
                });
            }
            if !slice_rules.is_empty() || !access.generic_rules.is_empty() {
                slice_documents.push(AccessIr {
                    access_version: IrVersion01::V0_1,
                    policy_id: format!(
                        "slice:{}:{}",
                        artifact.artifact_id.len(),
                        artifact.artifact_id
                    ),
                    rules: slice_rules,
                    generic_rules: access.generic_rules,
                    principal_catalog: Vec::new(),
                    extensions: None,
                });
            }
        }
        if documents.is_empty() && slice_documents.is_empty() {
            return Ok(Self::none());
        }
        let compile_pair = |docs: &[AccessIr]| -> Result<Option<Compiled>, SeedError> {
            if docs.is_empty() {
                return Ok(None);
            }
            let collection: Vec<AccessIr> = docs
                .iter()
                .map(|document| AccessIr {
                    rules: document
                        .rules
                        .iter()
                        .map(|rule| AccessRule {
                            all_of: rule
                                .all_of
                                .iter()
                                .filter(|condition| !reads_row(condition))
                                .cloned()
                                .collect(),
                            ..rule.clone()
                        })
                        .collect(),
                    ..document.clone()
                })
                .collect();
            Ok(Some(Compiled {
                rows: Stage::compile(types, docs)?,
                collection: Stage::compile(types, &collection)?,
            }))
        };
        Ok(Self {
            governed,
            compiled: compile_pair(&documents)?,
            slice_compiled: compile_pair(&slice_documents)?,
            pdps: Mutex::default(),
        })
    }

    /// Whether declared rules decide reads of `object_type`.
    #[must_use]
    pub fn governs(&self, object_type: &str) -> bool {
        self.governed.contains(object_type)
    }

    /// Whether the declared rules let `caller` read what `access` asks: that
    /// row with the values it carries when it carries [`ROW_MARKER`]; its
    /// collection when it carries [`COLLECTION_MARKER`] (a question gate,
    /// whose id is the question) or its id is its type; else a row. `true`
    /// for a type no declared rule governs.
    #[must_use]
    pub fn permits_request(&self, caller: &Caller, access: &AccessRequest) -> bool {
        let resource = access.resource();
        let row = resource.attributes.contains_key(ROW_MARKER)
            || (!resource.attributes.contains_key(COLLECTION_MARKER)
                && resource.id != resource.object_type);
        let stage = if row {
            ReadStage::Row(&resource.attributes)
        } else {
            ReadStage::Collection
        };
        self.permits(
            caller,
            access.scope(),
            (&resource.object_type, &resource.id, &resource.scope),
            access.capability(),
            stage,
        )
    }

    /// Whether the declared read or purpose-scoped slice-read rules let `caller`
    /// read `access` inside an action slice. `true` for an ungoverned type.
    #[must_use]
    pub fn permits_slice_request(&self, caller: &Caller, access: &AccessRequest) -> bool {
        let resource = access.resource();
        let row = resource.attributes.contains_key(ROW_MARKER)
            || (!resource.attributes.contains_key(COLLECTION_MARKER)
                && resource.id != resource.object_type);
        let stage = if row {
            ReadStage::Row(&resource.attributes)
        } else {
            ReadStage::Collection
        };
        self.permits_inner(
            true,
            caller,
            access.scope(),
            (&resource.object_type, &resource.id, &resource.scope),
            access.capability(),
            stage,
        )
    }

    /// Whether the declared rules let `caller` read every row of the type
    /// `access` names at once, whatever their values. `true` for a type no
    /// declared rule governs.
    #[must_use]
    pub fn unconditional(&self, caller: &Caller, access: &AccessRequest) -> bool {
        let resource = access.resource();
        self.permits_inner(
            false,
            caller,
            access.scope(),
            (&resource.object_type, &resource.id, &resource.scope),
            access.capability(),
            ReadStage::Row(&BTreeMap::new()),
        )
    }

    /// Whether the declared read or slice-read rules let `caller` read every
    /// row of the type `access` names at once inside an action slice/aggregate.
    #[must_use]
    pub fn unconditional_slice(&self, caller: &Caller, access: &AccessRequest) -> bool {
        let resource = access.resource();
        self.permits_inner(
            true,
            caller,
            access.scope(),
            (&resource.object_type, &resource.id, &resource.scope),
            access.capability(),
            ReadStage::Row(&BTreeMap::new()),
        )
    }

    /// Whether the declared rules let `caller` read `(object_type, id)` in
    /// `resource_scope` at `stage`, asked in `scope` for `capability`. `true`
    /// for a type no declared rule governs; every error denies.
    #[must_use]
    pub fn permits(
        &self,
        caller: &Caller,
        scope: Option<&ScopeKey>,
        target: (&str, &str, &ScopeKey),
        capability: &str,
        stage: ReadStage<'_>,
    ) -> bool {
        self.permits_inner(false, caller, scope, target, capability, stage)
    }

    /// Like [`Self::permits`], also honoring explicit `norn.read.slice` rules
    /// for action slice reads.
    #[must_use]
    pub fn permits_slice(
        &self,
        caller: &Caller,
        scope: Option<&ScopeKey>,
        target: (&str, &str, &ScopeKey),
        capability: &str,
        stage: ReadStage<'_>,
    ) -> bool {
        self.permits_inner(true, caller, scope, target, capability, stage)
    }

    fn permits_inner(
        &self,
        allow_slice: bool,
        caller: &Caller,
        scope: Option<&ScopeKey>,
        (object_type, id, resource_scope): (&str, &str, &ScopeKey),
        capability: &str,
        stage: ReadStage<'_>,
    ) -> bool {
        if !self.governs(object_type) {
            return true;
        }
        let compiled = if allow_slice {
            &self.slice_compiled
        } else {
            &self.compiled
        };
        let (Some(compiled), Some(scope)) = (compiled, scope) else {
            return false;
        };
        let (rows, policy, values) = match stage {
            ReadStage::Collection => (false, &compiled.collection, None),
            ReadStage::Row(values) => (true, &compiled.rows, Some(values)),
        };
        let Some(pdp) = self.pdp(allow_slice, rows, policy, &caller.subject_id, scope) else {
            return false;
        };
        let principal = if policy.principal_id {
            BTreeMap::from([(
                PRINCIPAL_ID.to_owned(),
                AttrValue::String(caller.subject_id.clone()),
            )])
        } else {
            BTreeMap::new()
        };
        let request = AccessRequest::new(
            &VerifiedPrincipal::new(
                caller.subject_id.clone(),
                ActorKind::User,
                None,
                caller.roles.clone(),
                principal,
            ),
            Some(scope.clone()),
            capability,
            READ_ACTION,
            ResourceInput {
                object_type: object_type.to_owned(),
                id: id.to_owned(),
                scope: resource_scope.clone(),
                attributes: values
                    .map_or_else(BTreeMap::new, |values| policy.values(object_type, values)),
            },
            BTreeMap::new(),
            Binding::Unbound(UnboundProfile::HostedRead),
        );
        authz::authorize(&pdp, &request).is_ok()
    }

    /// `subject`'s PDP over `policy` in `scope`: the kept one, or built and
    /// kept. `None` (deny) when the grant does not compile.
    fn pdp(
        &self,
        allow_slice: bool,
        rows: bool,
        policy: &Stage,
        subject: &str,
        scope: &ScopeKey,
    ) -> Option<Arc<Pdp>> {
        let key: PdpKey = (allow_slice, rows, subject.to_owned(), scope.clone());
        let mut kept = self
            .pdps
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if let Some(pdp) = kept.get(&key) {
            return Some(Arc::clone(pdp));
        }
        let pdp = Arc::new(
            Pdp::new(
                policy.base.policy_set().clone(),
                &[CapabilityGrant {
                    subject_id: subject.to_owned(),
                    actor_kind: ActorKind::User,
                    agent_session_id: None,
                    scope: Some(scope.clone()),
                    capabilities: [
                        norn_api::authz::ReadCapability::Population,
                        norn_api::authz::ReadCapability::Values,
                        norn_api::authz::ReadCapability::Sources,
                    ]
                    .into_iter()
                    .map(|capability| capability_name(capability).to_owned())
                    .collect(),
                    binding: None,
                }],
            )
            .ok()?,
        );
        if kept.len() >= KEPT_PDPS {
            kept.clear();
        }
        kept.insert(key, Arc::clone(&pdp));
        Some(pdp)
    }
}

/// The declared read rules a host decides by, and the definitions version
/// they were compiled from.
#[derive(Debug)]
pub struct ReadsState {
    /// The active definitions version the rules were compiled from.
    from: CompiledFrom,
    /// The compiled rules, or why they could not be (every read then denies).
    reads: Result<Arc<DeclaredReads>, String>,
}

impl Default for ReadsState {
    fn default() -> Self {
        Self {
            from: CompiledFrom::Nothing,
            reads: Ok(Arc::new(DeclaredReads::none())),
        }
    }
}

impl ReadsState {
    /// The compiled rules, or `None` when they failed (fail closed).
    #[must_use]
    pub fn reads(&self) -> Option<Arc<DeclaredReads>> {
        self.reads.as_ref().ok().map(Arc::clone)
    }

    /// The active definitions version the rules were compiled from, if any.
    #[must_use]
    pub const fn version(&self) -> Option<u64> {
        match self.from {
            CompiledFrom::Version(version) => version,
            CompiledFrom::Nothing => None,
        }
    }

    /// Why the rules failed, if they did.
    #[must_use]
    pub fn error(&self) -> Option<&str> {
        self.reads.as_ref().err().map(String::as_str)
    }
}

/// Where a host's declared read rules are installed.
pub type ReadsSlot = Arc<RwLock<ReadsState>>;

/// The declared rules in `slot`, or `None` (deny) when they failed or the
/// slot is poisoned.
#[must_use]
pub fn current(slot: &RwLock<ReadsState>) -> Option<Arc<DeclaredReads>> {
    slot.read().ok().and_then(|state| state.reads())
}

/// What a slot's rules were compiled from.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum CompiledFrom {
    /// No definitions were read yet (or they could not be).
    Nothing,
    /// The active definitions at this version (`None`: none installed).
    Version(Option<u64>),
}

/// Install `reads`, compiled `from`, into `slot`.
fn install(slot: &RwLock<ReadsState>, from: CompiledFrom, reads: Result<DeclaredReads, String>) {
    let state = ReadsState {
        from,
        reads: reads.map(Arc::new),
    };
    match slot.write() {
        Ok(mut guard) => *guard = state,
        // A poisoned slot still takes the new rules: never the old ones.
        Err(poisoned) => *poisoned.into_inner() = state,
    }
}

/// The declared read rules of the retained definitions `artifacts`, compiled
/// against the model a host serves them with.
///
/// # Errors
/// The model or the rules do not compile.
pub fn compile_artifacts(artifacts: &[ArtifactEnvelope]) -> Result<DeclaredReads, String> {
    let model =
        norn_api::kernel_set::kernel_model(artifacts).map_err(|error| format!("{error:?}"))?;
    let served = norn_api::action_admission::prepare_action_model_for(&model, artifacts)
        .map_err(|refusal| refusal.explanation)?;
    let types: Vec<ObjectTypeDef> = served.object_types().cloned().collect();
    DeclaredReads::compile(&types, artifacts).map_err(|error| error.0)
}

/// [`compile_artifacts`] of one revision's canonical set.
///
/// # Errors
/// The set does not decode, or [`compile_artifacts`] fails.
pub fn compile_set(canonical_set: &str) -> Result<DeclaredReads, String> {
    compile_artifacts(&norn_api::kernel_set::retained_artifacts(canonical_set)?)
}

/// Recompile `slot` from `host`'s active definitions when their version
/// changed (or the last compile failed). Definitions that cannot be read
/// install a failure: every read then denies until they can.
pub fn refresh<E: SqlEngine>(slot: &RwLock<ReadsState>, host: &DevHost<E>) {
    let version = match host.active_definitions_version() {
        Ok(version) => version,
        Err(refusal) => {
            install(slot, CompiledFrom::Nothing, Err(refusal.explanation));
            return;
        }
    };
    let fresh = slot
        .read()
        .is_ok_and(|state| state.from == CompiledFrom::Version(version) && state.reads.is_ok());
    if fresh {
        return;
    }
    let compiled = match host.active_definitions() {
        Err(refusal) => Err(refusal.explanation),
        Ok(None) => Ok(DeclaredReads::none()),
        Ok(Some(active)) => compile_set(&active.canonical_set),
    };
    install(slot, CompiledFrom::Version(version), compiled);
}

#[cfg(test)]
#[path = "reads_tests.rs"]
pub(crate) mod tests;
