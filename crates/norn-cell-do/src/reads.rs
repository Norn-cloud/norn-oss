//! the declared entity read policies of a cell's active definitions,
//! decided on the hosted (Durable Object and Rivet) and dev hosts by the same
//! kernel PDP the local cell's policy follows.
//!
//! A definitions revision may declare `norn.read` rules in its `policy`
//! artifacts (the `AccessIR` form). Every such rule, narrowed to `norn.read`,
//! and every generic entitlement rule (expanded over the admitted
//! type/action catalog, which holds `norn.read` for every business type, as
//! `norn-authz` lowers it) is compiled against the Cedar schema projected
//! from the served model. Each declaring type in a concrete row's lineage
//! must permit the read. The host's grant table remains the PDP's capability
//! conjunct.
//!
//! - A row is decided by the full rules over the row's projected scalar
//!   values ([`row_attributes`]); a value of another shape is left out, so a
//!   condition on it never holds. Relation predicates compile as the PDP
//!   lowers them; the hosts verify no `represents` identity for a principal
//!   and carry no link values, so a relation predicate never holds here.
//!   `LocalCell` can verify committed links for direct reads against its
//!   captured snapshot.
//! - A collection gate is decided by the same rules with every condition on
//!   the row (resource and relation conditions) left out: the caller may read
//!   some row. Each row is then decided on its own, so a row the caller may
//!   not read is absent, never counted.
//! - A keyed action slice defers resource predicates to its row, and keeps
//!   relation conditions at the type gate. A whole-type answer (an aggregate,
//!   a compact bucket, or a list slice) needs an unconditional permit for
//!   every concrete type in the requested range.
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
use norn_cell::{Model, engine::SqlEngine};
use norn_ir::access::{AccessCondition, AccessIr, AccessRule, PolicyRoot, SLICE_READ_ACTION};
use norn_ir::{ArtifactEnvelope, ArtifactKind, ObjectTypeDef, RuntimeObject, RuntimeValue};
use norn_kernel::authz::{
    self, AccessRequest, ActorKind, AttrValue, AuthzSchema, Binding, CapabilityGrant, Pdp,
    ResourceInput, ScopeKey, UnboundProfile, VerifiedPrincipal,
};
use norn_projections::{
    CedarAttribute, CedarPrincipalAttribute, project_cedar_schema_with_catalog,
    project_cedar_schema_with_catalog_and_principal_attributes,
};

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
        RuntimeValue::Number(number) => value
            .as_i64()
            .filter(|_| number.is_integer())
            .map(AttrValue::Long),
        RuntimeValue::Null | RuntimeValue::Array(_) | RuntimeValue::Object(_) => None,
    }
}

fn is_role_only_rule(rule: &AccessRule) -> bool {
    rule.all_of
        .iter()
        .all(|cond| matches!(cond, AccessCondition::Role(_)))
}

fn rule_subsumed_by_unconditional_roles(rule: &AccessRule, unconditional: &[&AccessRule]) -> bool {
    rule.all_of.iter().any(|cond| {
        let AccessCondition::Role(role) = cond else {
            return false;
        };
        !role.any_of.is_empty()
            && role.any_of.iter().all(|role_name| {
                unconditional.iter().any(|grant| {
                    grant
                        .scope
                        .dimensions
                        .iter()
                        .all(|dim| rule.scope.dimensions.contains(dim))
                        && grant.all_of.iter().all(|g| match g {
                            AccessCondition::Role(grant_role) => {
                                grant_role.any_of.iter().any(|r| r == role_name)
                            }
                            AccessCondition::Rel(_)
                            | AccessCondition::Context(_)
                            | AccessCondition::Resource(_)
                            | AccessCondition::Marking(_)
                            | AccessCondition::Entitlement(_) => false,
                        })
                })
            })
    })
}

fn has_conditional_read_rule(docs: &[AccessIr]) -> bool {
    let unconditional: Vec<&AccessRule> = docs
        .iter()
        .flat_map(|doc| doc.rules.iter())
        .filter(|rule| is_role_only_rule(rule))
        .collect();
    docs.iter()
        .flat_map(|doc| doc.rules.iter())
        .filter(|rule| !is_role_only_rule(rule))
        .any(|rule| !rule_subsumed_by_unconditional_roles(rule, &unconditional))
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
    /// The verified principal attributes the rules read (`id` plus verified JWT claims).
    principal_attributes: BTreeMap<String, CedarPrincipalAttribute>,
    /// The projected scalar attributes of each resource type.
    attributes: BTreeMap<String, BTreeMap<String, CedarAttribute>>,
}

impl Stage {
    fn compile(
        types: &[ObjectTypeDef],
        interfaces: &[norn_ir::InterfaceDef],
        property_types: &[norn_ir::PropertyTypeDef],
        documents: &[AccessIr],
    ) -> Result<Self, SeedError> {
        let plain = project_cedar_schema_with_catalog(types, interfaces, property_types, &[]);
        let principal = authz::infer_principal_attributes(documents, &plain)
            .map_err(|error| SeedError(format!("declared read policy: {error}")))?;
        if let Some((name, _)) = principal.iter().find(|(name, kind)| {
            let supported_custom = norn_api::principal::is_valid_principal_attribute_name(name)
                && matches!(
                    kind,
                    CedarPrincipalAttribute::Bool
                        | CedarPrincipalAttribute::Long
                        | CedarPrincipalAttribute::String
                        | CedarPrincipalAttribute::StringSet
                );
            !(matches!(
                (name.as_str(), kind),
                (PRINCIPAL_ID, CedarPrincipalAttribute::String)
                    | (ENTITLEMENT_KINDS, CedarPrincipalAttribute::StringSet)
            ) || supported_custom)
        }) {
            return Err(SeedError(format!(
                "declared read policy: principal attribute {name:?} is reserved or has an unsupported type"
            )));
        }
        let projection = project_cedar_schema_with_catalog_and_principal_attributes(
            types,
            interfaces,
            property_types,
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
            principal_attributes: principal,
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

/// Identifies either an explicit lineage layer or the separate generic layer.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum LayerId {
    Explicit(usize),
    Generic,
}

/// Policy layers governing one concrete object type.
#[derive(Debug, Clone, Copy)]
struct TypeGovernance {
    /// Number of independent explicit lineage groups covering this type.
    depth: usize,
    /// Layer index of this concrete type's own explicit group, if declared.
    own_layer: Option<usize>,
    /// Whether expanded generic entitlement rules also cover this type.
    generic: bool,
}

/// Caller identity and scope for PDP caching.
type CallerKey = (String, &'static str, ScopeKey);

/// One stage, slice-mode flag, and layer within a caller's PDP cache entry.
type StageKey = (bool, bool, LayerId);

/// The declared read rules of one definitions revision.
pub struct DeclaredReads {
    /// Policy groups each concrete type must satisfy.
    governed: BTreeMap<String, TypeGovernance>,
    /// Governed concrete descendants of each declared read range.
    descendants: BTreeMap<String, Vec<String>>,
    /// Types whose lineage carries any non-role-only read/slice-read rule or
    /// generic entitlement rule (not safe for row-independent reference lineage).
    row_conditional_types: BTreeSet<String>,
    compiled: Vec<Option<Compiled>>,
    slice_compiled: Vec<Option<Compiled>>,
    generic_compiled: Option<Compiled>,
    generic_slice_compiled: Option<Compiled>,
    pdps: Mutex<BTreeMap<CallerKey, BTreeMap<StageKey, Arc<Pdp>>>>,
}

impl std::fmt::Debug for DeclaredReads {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("DeclaredReads")
            .field("governed", &self.governed)
            .finish_non_exhaustive()
    }
}

impl DeclaredReads {
    /// No declared rule: every type keeps the host's own read policy.
    #[must_use]
    pub fn none() -> Self {
        Self {
            governed: BTreeMap::new(),
            descendants: BTreeMap::new(),
            row_conditional_types: BTreeSet::new(),
            compiled: Vec::new(),
            slice_compiled: Vec::new(),
            generic_compiled: None,
            generic_slice_compiled: None,
            pdps: Mutex::default(),
        }
    }

    /// Compile the declared rules for the served types and their interfaces.
    ///
    /// # Errors
    /// The model or rules cannot be compiled.
    pub fn compile(
        types: &[ObjectTypeDef],
        artifacts: &[ArtifactEnvelope],
    ) -> Result<Self, SeedError> {
        let model = norn_api::kernel_set::kernel_model(artifacts)
            .map_err(|error| SeedError(format!("{error:?}")))?;
        let interfaces: Vec<_> = model.interfaces().cloned().collect();
        let served =
            Model::from_definitions_with_interfaces(types, model.property_types(), &interfaces)
                .map_err(|error| SeedError(error.to_string()))?;
        Self::compile_model(&served, artifacts)
    }

    fn compile_model(model: &Model, artifacts: &[ArtifactEnvelope]) -> Result<Self, SeedError> {
        let types: Vec<_> = model.object_types().cloned().collect();
        let interfaces: Vec<_> = model.interfaces().cloned().collect();
        let property_types = model.property_types();
        let plain = project_cedar_schema_with_catalog(&types, &interfaces, property_types, &[]);
        let mut by_governor: BTreeMap<String, Vec<AccessIr>> = BTreeMap::new();
        let mut generic_types: BTreeSet<String> = BTreeSet::new();
        let mut generic = Vec::new();
        for artifact in artifacts {
            if artifact.kind() != ArtifactKind::Policy {
                continue;
            }
            let root: PolicyRoot = serde_json::to_value(artifact.payload.to_json_value())
                .and_then(serde_json::from_value)
                .map_err(|error| SeedError(format!("{}: {error}", artifact.artifact_id)))?;
            let PolicyRoot::Access(mut access) = root else {
                continue;
            };
            access.policy_id = format!(
                "read:{}:{}",
                artifact.artifact_id.len(),
                artifact.artifact_id
            );
            let expanded = authz::expand_generic_access_rules(&access, &plain)
                .map_err(|error| SeedError(format!("declared read policy: {error}")))?;
            for rule in expanded {
                if rule
                    .actions
                    .iter()
                    .any(|id| id == READ_ACTION || id == SLICE_READ_ACTION)
                {
                    generic_types.insert(rule.resource_type.0);
                }
            }
            let mut rules = BTreeMap::<String, Vec<AccessRule>>::new();
            let mut seen = BTreeSet::new();
            for rule in std::mem::take(&mut access.rules) {
                if rule
                    .actions
                    .iter()
                    .any(|id| id == READ_ACTION || id == SLICE_READ_ACTION)
                    && (model.has_type(rule.resource_type.as_str())
                        || interfaces
                            .iter()
                            .any(|ty| ty.name.as_str() == rule.resource_type.as_str()))
                {
                    if !seen.insert(rule.rule_id.clone()) {
                        return Err(SeedError(format!("duplicate read rule: {}", rule.rule_id)));
                    }
                    rules
                        .entry(rule.resource_type.0.clone())
                        .or_default()
                        .push(rule);
                }
            }
            for (resource, rules) in rules {
                by_governor.entry(resource).or_default().push(AccessIr {
                    rules,
                    generic_rules: Vec::new(),
                    ..access.clone()
                });
            }
            if !access.generic_rules.is_empty() {
                generic.push(access);
            }
        }

        let conditional_governors: BTreeSet<&str> = by_governor
            .iter()
            .filter(|(_, docs)| has_conditional_read_rule(docs))
            .map(|(governor, _)| governor.as_str())
            .collect();
        let mut layers: Vec<Vec<AccessIr>> = Vec::new();
        let mut reads = Self::none();
        let ranges = types
            .iter()
            .map(|ty| ty.name.as_str())
            .chain(interfaces.iter().map(|ty| ty.name.as_str()));
        let in_generic = |key: &str| generic_types.contains(key);
        let in_cond = |key: &str| conditional_governors.contains(key);
        for ty in &types {
            let name = ty.name.as_str();
            let mut depth = 0;
            let mut own_layer = None;
            let mut row_conditional = in_generic(name);
            for (governor, docs) in &by_governor {
                if !model.is_a(name, governor) {
                    continue;
                }
                if in_cond(governor.as_str()) {
                    row_conditional = true;
                }
                if governor == name {
                    own_layer = Some(depth);
                }
                if layers.len() == depth {
                    layers.push(Vec::new());
                }
                if let Some(slot) = layers.get_mut(depth) {
                    slot.extend(docs.iter().map(|doc| {
                        AccessIr {
                            policy_id: format!("{}:{name}", doc.policy_id),
                            rules: doc
                                .rules
                                .iter()
                                .map(|rule| AccessRule {
                                    resource_type: ty.name.clone(),
                                    ..rule.clone()
                                })
                                .collect(),
                            ..doc.clone()
                        }
                    }));
                }
                depth = depth.saturating_add(1);
            }
            let has_generic = generic_types.contains(name);
            if depth > 0 || has_generic {
                reads.governed.insert(
                    name.to_owned(),
                    TypeGovernance {
                        depth,
                        own_layer,
                        generic: has_generic,
                    },
                );
                for range in ranges.clone().filter(|range| model.is_a(name, range)) {
                    reads
                        .descendants
                        .entry(range.to_owned())
                        .or_default()
                        .push(name.to_owned());
                    if row_conditional {
                        reads.row_conditional_types.insert(range.to_owned());
                    }
                }
            }
        }
        let compile_pair =
            |docs: Vec<AccessIr>, slice: bool| -> Result<Option<Compiled>, SeedError> {
                let docs: Vec<_> =
                    docs.into_iter()
                        .filter_map(|mut doc| {
                            doc.rules.retain_mut(|rule| {
                                let included = rule.actions.iter().any(|id| {
                                    id == READ_ACTION || (slice && id == SLICE_READ_ACTION)
                                });
                                if included {
                                    rule.actions = vec![READ_ACTION.to_owned()];
                                }
                                included
                            });
                            (!doc.rules.is_empty() || !doc.generic_rules.is_empty()).then_some(doc)
                        })
                        .collect();
                if docs.is_empty() {
                    return Ok(None);
                }
                let collection: Vec<_> = docs
                    .iter()
                    .map(|doc| {
                        let mut doc = doc.clone();
                        for rule in &mut doc.rules {
                            rule.all_of.retain(|condition| {
                                if slice {
                                    !matches!(condition, AccessCondition::Resource(_))
                                } else {
                                    !condition.reads_row()
                                }
                            });
                        }
                        doc
                    })
                    .collect();
                let compile = |docs| Stage::compile(&types, &interfaces, property_types, docs);
                Ok(Some(Compiled {
                    rows: compile(&docs)?,
                    collection: compile(&collection)?,
                }))
            };
        for layer in layers {
            reads.compiled.push(compile_pair(layer.clone(), false)?);
            reads.slice_compiled.push(compile_pair(layer, true)?);
        }
        if !generic.is_empty() {
            reads.generic_compiled = compile_pair(generic.clone(), false)?;
            reads.generic_slice_compiled = compile_pair(generic, true)?;
        }
        Ok(reads)
    }

    /// Whether declared rules decide reads of `object_type`.
    #[must_use]
    pub fn governs(&self, object_type: &str) -> bool {
        self.governed.contains_key(object_type)
    }

    /// Whether explicit `norn.read` / `norn.read.slice` policies for
    /// `object_type` and its concrete subtypes are independent of stored row
    /// values, relations, context, markings, and entitlements.
    #[must_use]
    pub fn is_row_independent(&self, object_type: &str) -> bool {
        !self.row_conditional_types.contains(object_type)
    }

    pub(crate) fn governs_range(&self, object_type: &str) -> bool {
        self.descendants.contains_key(object_type)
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
        self.unconditional_with(false, caller, access)
    }

    /// Whether the declared read or slice-read rules let `caller` read every
    /// row of the type `access` names at once inside an action slice/aggregate.
    #[must_use]
    pub fn unconditional_slice(&self, caller: &Caller, access: &AccessRequest) -> bool {
        self.unconditional_with(true, caller, access)
    }

    fn unconditional_with(&self, slice: bool, caller: &Caller, access: &AccessRequest) -> bool {
        let resource = access.resource();
        self.descendants
            .get(&resource.object_type)
            .is_none_or(|types| {
                types.iter().all(|concrete| {
                    self.permits_inner(
                        slice,
                        caller,
                        access.scope(),
                        (concrete, &resource.id, &resource.scope),
                        access.capability(),
                        ReadStage::Row(&BTreeMap::new()),
                    )
                })
            })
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
        let Some(&gov) = self.governed.get(object_type) else {
            return true;
        };
        let Some(scope) = scope else {
            return false;
        };
        let (layers, generic_compiled) = if allow_slice {
            (&self.slice_compiled, self.generic_slice_compiled.as_ref())
        } else {
            (&self.compiled, self.generic_compiled.as_ref())
        };
        let generic_allows = || {
            gov.generic
                && generic_compiled.is_some_and(|compiled| {
                    self.permits_layer(
                        (allow_slice, LayerId::Generic, compiled),
                        caller,
                        scope,
                        (object_type, id, resource_scope),
                        capability,
                        stage,
                    )
                })
        };
        let explicit_ok = layers
            .iter()
            .take(gov.depth)
            .enumerate()
            .all(|(layer, compiled)| {
                let allowed = compiled.as_ref().is_some_and(|compiled| {
                    self.permits_layer(
                        (allow_slice, LayerId::Explicit(layer), compiled),
                        caller,
                        scope,
                        (object_type, id, resource_scope),
                        capability,
                        stage,
                    )
                });
                allowed || (gov.own_layer == Some(layer) && generic_allows())
            });
        explicit_ok && (gov.own_layer.is_some() || !gov.generic || generic_allows())
    }

    fn permits_layer(
        &self,
        (allow_slice, layer, compiled): (bool, LayerId, &Compiled),
        caller: &Caller,
        scope: &ScopeKey,
        (object_type, id, resource_scope): (&str, &str, &ScopeKey),
        capability: &str,
        stage: ReadStage<'_>,
    ) -> bool {
        let (rows, policy, values) = match stage {
            ReadStage::Collection => (false, &compiled.collection, None),
            ReadStage::Row(values) => (true, &compiled.rows, Some(values)),
        };
        let actor_kind = match caller.actor_kind {
            "user" => ActorKind::User,
            "service" => ActorKind::Service,
            _ => return false,
        };
        let Some(pdp) = self.pdp(
            (allow_slice, rows, layer),
            policy,
            &caller.subject_id,
            (caller.actor_kind, actor_kind),
            scope,
        ) else {
            return false;
        };
        let principal = caller.projected_attributes(&policy.principal_attributes);
        let request = AccessRequest::new(
            &VerifiedPrincipal::new(
                caller.subject_id.clone(),
                actor_kind,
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
        stage_key: StageKey,
        policy: &Stage,
        subject: &str,
        (actor_kind_tag, actor_kind): (&'static str, ActorKind),
        scope: &ScopeKey,
    ) -> Option<Arc<Pdp>> {
        let caller_key: CallerKey = (subject.to_owned(), actor_kind_tag, scope.clone());
        let mut kept = self
            .pdps
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if let Some(pdp) = kept
            .get(&caller_key)
            .and_then(|stages| stages.get(&stage_key))
        {
            return Some(Arc::clone(pdp));
        }
        let pdp = Arc::new(
            Pdp::new(
                policy.base.policy_set().clone(),
                &[CapabilityGrant {
                    subject_id: subject.to_owned(),
                    actor_kind,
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
        if !kept.contains_key(&caller_key) && kept.len() >= KEPT_PDPS {
            kept.clear();
        }
        kept.entry(caller_key)
            .or_default()
            .insert(stage_key, Arc::clone(&pdp));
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
    DeclaredReads::compile_model(&served, artifacts).map_err(|error| error.0)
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
