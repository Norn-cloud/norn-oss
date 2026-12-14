//! Shared declared entity read-policy compiler and evaluator.
//!
//! Used by both hosted/dev cell servers (`norn-cell-do::reads`) and
//! `norn explain` (`object --who-can-read`, `role`) so semantic access
//! explanations and live runtime read enforcement share one exact policy
//! compiler and Cedar PDP evaluation path with zero duplicated evaluator.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::{Arc, Mutex};

use norn_cell::Model;
use norn_ir::access::{AccessCondition, AccessIr, AccessRule, PolicyRoot, SLICE_READ_ACTION};
use norn_ir::{ArtifactEnvelope, ArtifactKind, ObjectTypeDef, RuntimeObject, RuntimeValue};
use norn_kernel::authz::cedar_projection::{
    CedarAttribute, CedarPrincipalAttribute, project_cedar_schema_with_catalog,
    project_cedar_schema_with_catalog_and_principal_attributes, project_host_access_schema,
};
use norn_kernel::authz::{
    self, AccessRequest, ActorKind, AttrValue, AuthzSchema, Binding, CapabilityGrant, Pdp,
    ResourceInput, ScopeKey, UnboundProfile, VerifiedPrincipal,
};

use crate::authz::ReadCapability;

#[path = "declared_reads_query.rs"]
mod query;
pub use query::{
    ConcreteReadDecision, ConcreteReadQuery, PolicyGovernance, ReadVerdict,
    action_declares_slice_type, compile_and_lineage, type_ancestry,
};

/// The `AccessIR` action id for direct object/collection reads.
pub const READ_ACTION: &str = "norn.read";

/// The resource attribute a row request carries so the policy decides it as
/// that row, never as its collection. It is not an identifier a property can
/// take, and it never reaches the PDP.
pub const ROW_MARKER: &str = "norn.row";

/// The resource attribute a collection gate carries when its id is not its
/// type (a question's gate names the question): the policy decides it as the
/// collection, and each row the question reads is then decided on its own.
pub const COLLECTION_MARKER: &str = "norn.collection";

/// The one principal attribute hosts always verify: the caller's subject id.
const PRINCIPAL_ID: &str = "id";

/// The principal attribute the PDP fills from its entitlement snapshot.
const ENTITLEMENT_KINDS: &str = "entitlement_kinds";

/// Shared empty attribute map for row-independent read checks.
pub(crate) static EMPTY_ATTRS: std::sync::LazyLock<BTreeMap<String, AttrValue>> =
    std::sync::LazyLock::new(BTreeMap::new);

/// The PDPs kept per compiled policy; past this many they are rebuilt.
const KEPT_PDPS: usize = 256;

/// Row-independent read decisions kept per compiled policy before reset.
const KEPT_DECISIONS: usize = 1024;

/// Capability name of a [`ReadCapability`].
#[must_use]
pub const fn read_capability_name(capability: ReadCapability) -> &'static str {
    match capability {
        ReadCapability::Population => "norn.read.population",
        ReadCapability::Values => "norn.read.values",
        ReadCapability::Sources => "norn.read.sources",
    }
}

/// The resource attributes of a question's collection gate.
#[must_use]
pub fn collection_attributes() -> BTreeMap<String, AttrValue> {
    BTreeMap::from([(COLLECTION_MARKER.to_owned(), AttrValue::Bool(true))])
}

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

/// Verified caller identity passed to [`DeclaredReads`] evaluation.
#[derive(Debug, Clone)]
pub struct ReadCaller<'a> {
    /// Norn subject id.
    pub subject_id: &'a str,
    /// Verified Norn roles.
    pub roles: &'a [String],
    /// `"user"` or `"service"`.
    pub actor_kind: &'static str,
    /// Verified custom principal attributes.
    pub attributes: &'a BTreeMap<String, AttrValue>,
}

impl ReadCaller<'_> {
    /// Project verified attributes matching `expected` Cedar principal schema types.
    /// `"id"` always comes exclusively from `self.subject_id`; missing or
    /// mismatched attributes are omitted so Cedar fails closed.
    #[must_use]
    pub fn projected_attributes(
        &self,
        expected: &BTreeMap<String, CedarPrincipalAttribute>,
    ) -> BTreeMap<String, AttrValue> {
        let mut out = BTreeMap::new();
        for (name, kind) in expected {
            if name == PRINCIPAL_ID && matches!(kind, CedarPrincipalAttribute::String) {
                out.insert(name.clone(), AttrValue::String(self.subject_id.to_owned()));
                continue;
            }
            if let Some(value) = self.attributes.get(name) {
                let matches_kind = match (kind, value) {
                    (CedarPrincipalAttribute::Bool, AttrValue::Bool(_))
                    | (CedarPrincipalAttribute::Long, AttrValue::Long(_))
                    | (CedarPrincipalAttribute::String, AttrValue::String(_)) => true,
                    (CedarPrincipalAttribute::StringSet, AttrValue::Set(items)) => items
                        .iter()
                        .all(|item| matches!(item, AttrValue::String(_))),
                    _ => false,
                };
                if matches_kind {
                    out.insert(name.clone(), value.clone());
                }
            }
        }
        out
    }
}

fn is_role_only_rule(rule: &AccessRule) -> bool {
    rule.all_of
        .iter()
        .all(|cond| matches!(cond, AccessCondition::Role(_)))
}

fn rule_subsumed_by_unconditional_roles(rule: &AccessRule, unconditional: &[&AccessRule]) -> bool {
    rule.all_of.iter().any(|cond| {
        let AccessCondition::Role(granted) = cond else {
            return false;
        };
        !granted.any_of.is_empty()
            && granted.any_of.iter().all(|role_name| {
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
    principal_attributes: BTreeMap<String, CedarPrincipalAttribute>,
    attributes: BTreeMap<String, BTreeMap<String, CedarAttribute>>,
}

impl Stage {
    fn compile(
        types: &[ObjectTypeDef],
        interfaces: &[norn_ir::InterfaceDef],
        property_types: &[norn_ir::PropertyTypeDef],
        documents: &[AccessIr],
    ) -> Result<Self, String> {
        let plain = project_cedar_schema_with_catalog(types, interfaces, property_types, &[]);
        let principal = authz::infer_principal_attributes(documents, &plain)
            .map_err(|error| format!("declared read policy: {error}"))?;
        if let Some((name, _)) = principal.iter().find(|(name, kind)| {
            let supported_custom = crate::principal::is_valid_principal_attribute_name(name)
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
            return Err(format!(
                "declared read policy: principal attribute {name:?} is reserved or has an unsupported type"
            ));
        }
        let projection = project_cedar_schema_with_catalog_and_principal_attributes(
            types,
            interfaces,
            property_types,
            &[],
            &principal,
        );
        let host = project_host_access_schema(types);
        let schema =
            AuthzSchema::from_projected_cedarschema_fragments(&[&projection.schema, &host])
                .map_err(|error| format!("declared read schema: {error}"))?;
        let compiled = authz::compile_all_projected(&schema, documents, &projection)
            .map_err(|error| format!("declared read policy: {error}"))?;
        let base =
            Pdp::new(compiled, &[]).map_err(|error| format!("declared read policy: {error}"))?;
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

    fn values(
        &self,
        object_type: &str,
        values: &BTreeMap<String, AttrValue>,
    ) -> BTreeMap<String, AttrValue> {
        if values.is_empty() {
            return BTreeMap::new();
        }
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

struct Compiled {
    rows: Stage,
    collection: Stage,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum LayerId {
    Explicit(usize),
    Generic,
}

#[derive(Debug, Clone, Copy)]
struct TypeGovernance {
    depth: usize,
    own_layer: Option<usize>,
    generic: bool,
}

type CallerKey = (String, &'static str, ScopeKey);
type StageKey = (bool, bool, LayerId);
type RowIndependentKey = (
    bool,
    bool,
    String,
    &'static str,
    Vec<String>,
    ScopeKey,
    String,
    ScopeKey,
    String,
);

struct ExtractedRules {
    by_governor: BTreeMap<String, Vec<AccessIr>>,
    generic_types: BTreeSet<String>,
    generic: Vec<AccessIr>,
}

fn has_read_or_slice_action(actions: &[String]) -> bool {
    actions
        .iter()
        .any(|id| id == READ_ACTION || id == SLICE_READ_ACTION)
}

fn has_stage_action(actions: &[String], slice: bool) -> bool {
    actions
        .iter()
        .any(|id| id == READ_ACTION || (slice && id == SLICE_READ_ACTION))
}

fn strip_rule_row_conditions(rule: &mut AccessRule, slice: bool) {
    rule.all_of.retain(|condition| {
        if slice {
            !matches!(condition, AccessCondition::Resource(_))
        } else {
            !condition.reads_row()
        }
    });
}

fn strip_row_conditions(doc: &AccessIr, slice: bool) -> AccessIr {
    let mut out = doc.clone();
    for rule in &mut out.rules {
        strip_rule_row_conditions(rule, slice);
    }
    out
}

fn filter_doc_for_stage(mut doc: AccessIr, slice: bool) -> Option<AccessIr> {
    doc.rules.retain_mut(|rule| {
        let included = has_stage_action(&rule.actions, slice);
        if included {
            rule.actions = vec![READ_ACTION.to_owned()];
        }
        included
    });
    (!doc.rules.is_empty() || !doc.generic_rules.is_empty()).then_some(doc)
}

fn extract_read_rules(
    model: &Model,
    types: &[ObjectTypeDef],
    interfaces: &[norn_ir::InterfaceDef],
    property_types: &[norn_ir::PropertyTypeDef],
    artifacts: &[ArtifactEnvelope],
) -> Result<ExtractedRules, String> {
    let plain = project_cedar_schema_with_catalog(types, interfaces, property_types, &[]);
    let interface_names: BTreeSet<&str> = interfaces.iter().map(|ty| ty.name.as_str()).collect();
    let mut by_governor: BTreeMap<String, Vec<AccessIr>> = BTreeMap::new();
    let mut generic_types: BTreeSet<String> = BTreeSet::new();
    let mut generic = Vec::new();
    for artifact in artifacts {
        if artifact.kind() != ArtifactKind::Policy {
            continue;
        }
        let root: PolicyRoot = artifact
            .payload
            .to_json_value()
            .decode()
            .map_err(|error| format!("{}: {error}", artifact.artifact_id))?;
        let PolicyRoot::Access(mut access) = root else {
            continue;
        };
        access.policy_id = format!(
            "read:{}:{}",
            artifact.artifact_id.len(),
            artifact.artifact_id
        );
        let expanded = authz::expand_generic_access_rules(&access, &plain)
            .map_err(|error| format!("declared read policy: {error}"))?;
        for rule in expanded {
            if has_read_or_slice_action(&rule.actions) {
                generic_types.insert(rule.resource_type.0);
            }
        }
        let mut rules = BTreeMap::<String, Vec<AccessRule>>::new();
        let mut seen = BTreeSet::new();
        for rule in std::mem::take(&mut access.rules) {
            let known_target = model.has_type(rule.resource_type.as_str())
                || BTreeSet::contains(&interface_names, rule.resource_type.as_str());
            if has_read_or_slice_action(&rule.actions) && known_target {
                if !seen.insert(rule.rule_id.clone()) {
                    return Err(format!("duplicate read rule: {}", rule.rule_id));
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
    Ok(ExtractedRules {
        by_governor,
        generic_types,
        generic,
    })
}

fn compile_stage_pair(
    types: &[ObjectTypeDef],
    interfaces: &[norn_ir::InterfaceDef],
    property_types: &[norn_ir::PropertyTypeDef],
    docs: Vec<AccessIr>,
    slice: bool,
) -> Result<Option<Compiled>, String> {
    let docs: Vec<_> = docs
        .into_iter()
        .filter_map(|doc| filter_doc_for_stage(doc, slice))
        .collect();
    if docs.is_empty() {
        return Ok(None);
    }
    let collection: Vec<_> = docs
        .iter()
        .map(|doc| strip_row_conditions(doc, slice))
        .collect();
    Ok(Some(Compiled {
        rows: Stage::compile(types, interfaces, property_types, &docs)?,
        collection: Stage::compile(types, interfaces, property_types, &collection)?,
    }))
}

fn build_governance_layers(
    model: &Model,
    types: &[ObjectTypeDef],
    interfaces: &[norn_ir::InterfaceDef],
    extracted: &ExtractedRules,
) -> (DeclaredReads, Vec<Vec<AccessIr>>) {
    let conditional_governors: BTreeSet<&str> = extracted
        .by_governor
        .iter()
        .filter(|(_, docs)| has_conditional_read_rule(docs))
        .map(|(governor, _)| governor.as_str())
        .collect();
    let mut layers: Vec<Vec<AccessIr>> = Vec::new();
    let mut reads = DeclaredReads::none();
    let ranges = types
        .iter()
        .map(|ty| ty.name.as_str())
        .chain(interfaces.iter().map(|ty| ty.name.as_str()));
    for ty in types {
        let name = ty.name.as_str();
        let mut depth = 0;
        let mut own_layer = None;
        let has_generic = BTreeSet::contains(&extracted.generic_types, name);
        let mut row_conditional = has_generic;
        for (governor, docs) in &extracted.by_governor {
            if !model.is_a(name, governor) {
                continue;
            }
            if BTreeSet::contains(&conditional_governors, governor.as_str()) {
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
    (reads, layers)
}

/// The compiled declared `norn.read` / `norn.read.slice` rules of one
/// definitions revision.
pub struct DeclaredReads {
    governed: BTreeMap<String, TypeGovernance>,
    descendants: BTreeMap<String, Vec<String>>,
    row_conditional_types: BTreeSet<String>,
    compiled: Vec<Option<Compiled>>,
    slice_compiled: Vec<Option<Compiled>>,
    generic_compiled: Option<Compiled>,
    generic_slice_compiled: Option<Compiled>,
    pdps: Mutex<BTreeMap<CallerKey, BTreeMap<StageKey, Arc<Pdp>>>>,
    row_independent_decisions: Mutex<BTreeMap<RowIndependentKey, bool>>,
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
            row_independent_decisions: Mutex::default(),
        }
    }

    /// Compile the declared rules for `types` and `artifacts`.
    ///
    /// # Errors
    /// Returns why the model or rules could not compile.
    pub fn compile(
        types: &[ObjectTypeDef],
        artifacts: &[ArtifactEnvelope],
    ) -> Result<Self, String> {
        let model =
            crate::kernel_set::kernel_model(artifacts).map_err(|error| format!("{error:?}"))?;
        let interfaces: Vec<_> = model.interfaces().cloned().collect();
        let served =
            Model::from_definitions_with_interfaces(types, model.property_types(), &interfaces)
                .map_err(|error| error.to_string())?;
        Self::compile_model(&served, artifacts)
    }

    /// Compile the declared rules of `artifacts` against their served model.
    ///
    /// # Errors
    /// Returns why the model or rules could not compile.
    pub fn compile_artifacts(artifacts: &[ArtifactEnvelope]) -> Result<Self, String> {
        let model =
            crate::kernel_set::kernel_model(artifacts).map_err(|error| format!("{error:?}"))?;
        let served = crate::action_admission::prepare_action_model_for(&model, artifacts)
            .map_err(|refusal| refusal.explanation)?;
        Self::compile_model(&served, artifacts)
    }

    /// Compile the declared rules of one revision's canonical artifact JSON.
    ///
    /// # Errors
    /// Returns why the artifact set failed to decode or compile.
    pub fn compile_set(canonical_set: &str) -> Result<Self, String> {
        Self::compile_artifacts(&crate::kernel_set::retained_artifacts(canonical_set)?)
    }

    /// Compile declared read rules against a prepared `model`.
    ///
    /// # Errors
    /// Returns why the rules could not compile.
    pub fn compile_model(model: &Model, artifacts: &[ArtifactEnvelope]) -> Result<Self, String> {
        let types: Vec<_> = model.object_types().cloned().collect();
        let interfaces: Vec<_> = model.interfaces().cloned().collect();
        let property_types = model.property_types();
        let extracted = extract_read_rules(model, &types, &interfaces, property_types, artifacts)?;
        let (mut reads, layers) = build_governance_layers(model, &types, &interfaces, &extracted);
        for layer in layers {
            reads.compiled.push(compile_stage_pair(
                &types,
                &interfaces,
                property_types,
                layer.clone(),
                false,
            )?);
            reads.slice_compiled.push(compile_stage_pair(
                &types,
                &interfaces,
                property_types,
                layer,
                true,
            )?);
        }
        if !extracted.generic.is_empty() {
            reads.generic_compiled = compile_stage_pair(
                &types,
                &interfaces,
                property_types,
                extracted.generic.clone(),
                false,
            )?;
            reads.generic_slice_compiled =
                compile_stage_pair(&types, &interfaces, property_types, extracted.generic, true)?;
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

    /// Whether declared rules govern `object_type` or any concrete subtype.
    #[must_use]
    pub fn governs_range(&self, object_type: &str) -> bool {
        self.descendants.contains_key(object_type)
    }

    /// Whether the declared rules let `caller` read what `access` asks: that
    /// row with the values it carries when it carries [`ROW_MARKER`]; its
    /// collection when it carries [`COLLECTION_MARKER`] or its id is its type;
    /// else a row. `true` for a type no declared rule governs.
    #[must_use]
    pub fn permits_request(&self, caller: &ReadCaller<'_>, access: &AccessRequest) -> bool {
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
    pub fn permits_slice_request(&self, caller: &ReadCaller<'_>, access: &AccessRequest) -> bool {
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
    /// `access` names at once, whatever their values. `true` for an ungoverned
    /// type.
    #[must_use]
    pub fn unconditional(&self, caller: &ReadCaller<'_>, access: &AccessRequest) -> bool {
        self.unconditional_with(false, caller, access)
    }

    /// Whether the declared read or slice-read rules let `caller` read every
    /// row of the type `access` names at once inside an action slice/aggregate.
    #[must_use]
    pub fn unconditional_slice(&self, caller: &ReadCaller<'_>, access: &AccessRequest) -> bool {
        self.unconditional_with(true, caller, access)
    }

    fn unconditional_with(
        &self,
        slice: bool,
        caller: &ReadCaller<'_>,
        access: &AccessRequest,
    ) -> bool {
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
        caller: &ReadCaller<'_>,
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
        caller: &ReadCaller<'_>,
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
        caller: &ReadCaller<'_>,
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
        let cache_key = self.is_row_independent(object_type).then(|| {
            (
                allow_slice,
                matches!(stage, ReadStage::Row(_)),
                caller.subject_id.to_owned(),
                caller.actor_kind,
                caller.roles.to_vec(),
                scope.clone(),
                object_type.to_owned(),
                resource_scope.clone(),
                capability.to_owned(),
            )
        });
        if let Some(key) = &cache_key
            && let Some(&cached) = self
                .row_independent_decisions
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .get(key)
        {
            return cached;
        }
        let (layers, generic_compiled) = if allow_slice {
            (&self.slice_compiled, self.generic_slice_compiled.as_ref())
        } else {
            (&self.compiled, self.generic_compiled.as_ref())
        };
        let eval_stage = if cache_key.is_some() && matches!(stage, ReadStage::Row(_)) {
            ReadStage::Row(&EMPTY_ATTRS)
        } else {
            stage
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
                        eval_stage,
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
                        eval_stage,
                    )
                });
                allowed || (gov.own_layer == Some(layer) && generic_allows())
            });
        let allowed = explicit_ok && (gov.own_layer.is_some() || !gov.generic || generic_allows());
        if let Some(key) = cache_key {
            let mut kept = self
                .row_independent_decisions
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            if kept.len() >= KEPT_DECISIONS {
                kept.clear();
            }
            kept.insert(key, allowed);
        }
        allowed
    }

    fn permits_layer(
        &self,
        (allow_slice, layer, compiled): (bool, LayerId, &Compiled),
        caller: &ReadCaller<'_>,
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
            caller.subject_id,
            (caller.actor_kind, actor_kind),
            scope,
        ) else {
            return false;
        };
        let principal = caller.projected_attributes(&policy.principal_attributes);
        let request = AccessRequest::new(
            &VerifiedPrincipal::new(
                caller.subject_id.to_owned(),
                actor_kind,
                None,
                caller.roles.to_vec(),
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
                        ReadCapability::Population,
                        ReadCapability::Values,
                        ReadCapability::Sources,
                    ]
                    .into_iter()
                    .map(|capability| read_capability_name(capability).to_owned())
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
