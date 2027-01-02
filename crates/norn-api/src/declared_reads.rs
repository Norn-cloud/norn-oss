use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

use norn_cell::Model;
use norn_ir::Keyed as _;
use norn_ir::access::{AccessCondition, AccessIr, AccessRule, PolicyRoot, SLICE_READ_ACTION};
use norn_ir::{ArtifactEnvelope, ArtifactKind, ObjectTypeDef, RuntimeObject, RuntimeValue};
use norn_kernel::authz::cedar_projection::{
    CedarAttribute, CedarPrincipalAttribute, CedarSchemaProjection,
};
use norn_kernel::authz::{
    self, AccessRequest, ActorKind, AttrValue, Binding, Pdp, ResourceInput, ScopeKey,
    UnboundProfile, VerifiedPrincipal,
};

use crate::access_schema::{AccessSchemas, RulesOnce, ScalarAttributes};
use crate::authz::ReadCapability;

#[path = "declared_reads_query.rs"]
mod query;
pub use query::{
    ConcreteReadDecision, ConcreteReadQuery, PolicyGovernance, ReadVerdict, compile_and_lineage,
};

pub const READ_ACTION: &str = "norn.read";

pub const ROW_MARKER: &str = "norn.row";

pub const COLLECTION_MARKER: &str = "norn.collection";

const PRINCIPAL_ID: &str = "id";
const SUBJECT_ID: &str = "subject_id";
const VERIFIED_SUBJECT: &str = "verified_subject";

const ENTITLEMENT_KINDS: &str = "entitlement_kinds";

const READ_CAPABILITIES: [&str; 3] = [
    read_capability_name(ReadCapability::Population),
    read_capability_name(ReadCapability::Values),
    read_capability_name(ReadCapability::Sources),
];

pub use crate::privacy::read_binding::read_capability_name;

#[must_use]
pub fn collection_attributes() -> BTreeMap<String, AttrValue> {
    BTreeMap::from([(COLLECTION_MARKER.to_owned(), AttrValue::Bool(true))])
}

#[must_use]
pub fn row_attributes(values: &RuntimeObject) -> BTreeMap<String, AttrValue> {
    let mut attributes: BTreeMap<String, AttrValue> = values
        .iter()
        .filter_map(|(name, value)| Some((name.clone(), scalar(value)?)))
        .keyed();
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

#[derive(Debug, Clone)]
pub struct ReadCaller<'a> {
    pub subject_id: &'a str,
    pub roles: &'a [String],
    pub actor_kind: &'static str,
    pub attributes: &'a BTreeMap<String, AttrValue>,
    pub verified: bool,
}

impl ReadCaller<'_> {
    pub(crate) fn principal(
        &self,
        expected: &BTreeMap<String, CedarPrincipalAttribute>,
    ) -> Option<VerifiedPrincipal> {
        let actor_kind = match self.actor_kind {
            "user" => ActorKind::User,
            "service" => ActorKind::Service,
            _ => return None,
        };
        VerifiedPrincipal::verify(norn_kernel::authz::PrincipalInput {
            subject_id: self.subject_id.to_owned(),
            actor_kind,
            agent_session_id: None,
            roles: self.roles.to_vec(),
            attributes: self.projected_attributes(expected),
        })
    }

    #[must_use]
    pub fn projected_attributes(
        &self,
        expected: &BTreeMap<String, CedarPrincipalAttribute>,
    ) -> BTreeMap<String, AttrValue> {
        let mut out = BTreeMap::new();
        for (name, kind) in expected {
            let subject = match name.as_str() {
                PRINCIPAL_ID | SUBJECT_ID => Some(true),
                VERIFIED_SUBJECT => Some(self.verified),
                _ => None,
            };
            if let Some(established) = subject {
                if established && matches!(kind, CedarPrincipalAttribute::String) {
                    out.insert(name.clone(), AttrValue::String(self.subject_id.to_owned()));
                }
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
                    (!has_stage_action(&rule.actions, false)
                        || has_stage_action(&grant.actions, false))
                        && grant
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

#[derive(Debug, Clone, Copy)]
pub enum ReadStage<'a> {
    Collection,
    Row(&'a BTreeMap<String, AttrValue>),
}

struct Stage {
    base: Pdp,
    principal_attributes: BTreeMap<String, CedarPrincipalAttribute>,
    attributes: Arc<ScalarAttributes>,
}

impl Stage {
    fn compile(schemas: &mut AccessSchemas<'_>, documents: &[AccessIr]) -> Result<Self, String> {
        let principal = authz::infer_principal_attributes(documents, schemas.plain())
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
                (
                    PRINCIPAL_ID | SUBJECT_ID | VERIFIED_SUBJECT,
                    CedarPrincipalAttribute::String
                ) | (ENTITLEMENT_KINDS, CedarPrincipalAttribute::StringSet)
            ) || supported_custom)
        }) {
            return Err(format!(
                "declared read policy: principal attribute {name:?} is reserved or has an unsupported type"
            ));
        }
        let shared = schemas
            .for_principal(&principal)
            .map_err(|error| format!("declared read schema: {error}"))?;
        let compiled = authz::compile_all_projected(&shared.schema, documents, &shared.projection)
            .map_err(|error| format!("declared read policy: {error}"))?;
        let base =
            Pdp::new(compiled, &[]).map_err(|error| format!("declared read policy: {error}"))?;
        Ok(Self {
            base,
            principal_attributes: principal,
            attributes: Arc::clone(&shared.scalars),
        })
    }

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
            .keyed()
    }
}

struct Compiled {
    rows: Arc<Stage>,
    collection: Arc<Stage>,
}

#[derive(Debug, Clone, Copy)]
struct TypeGovernance {
    depth: usize,
    own_layer: Option<usize>,
    generic: bool,
}

struct ExtractedRules {
    by_governor: BTreeMap<String, Vec<AccessIr>>,
    generic_types: BTreeSet<String>,
    generic: Vec<AccessIr>,
}

pub(crate) fn has_read_or_slice_action(actions: &[String]) -> bool {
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
    interfaces: &[norn_ir::InterfaceDef],
    plain: &CedarSchemaProjection,
    artifacts: &[ArtifactEnvelope],
) -> Result<ExtractedRules, String> {
    let interface_names: BTreeSet<&str> = interfaces.iter().map(|ty| ty.name.as_str()).collect();
    let mut by_governor: BTreeMap<String, Vec<AccessIr>> = BTreeMap::new();
    let mut generic_types: BTreeSet<String> = BTreeSet::new();
    let mut generic = Vec::new();
    for artifact in artifacts {
        if artifact.kind() != ArtifactKind::Policy {
            continue;
        }
        let root: PolicyRoot = crate::kernel_set::json_decode::decode_policy_root_ref(
            artifact.payload.as_object_map(),
        )
        .map_err(|error| format!("{}: {error}", artifact.artifact_id))?;
        let PolicyRoot::Access(mut access) = root else {
            continue;
        };
        access.policy_id = format!(
            "read:{}:{}",
            artifact.artifact_id.len(),
            artifact.artifact_id
        );
        let expanded = authz::expand_generic_access_rules(&access, plain)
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
    stages: &mut RulesOnce<'_, '_, Stage, String>,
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
    let collection = docs
        .iter()
        .map(|doc| strip_row_conditions(doc, slice))
        .collect();
    Ok(Some(Compiled {
        rows: stages.compile(docs)?,
        collection: stages.compile(collection)?,
    }))
}

pub(crate) fn named_fields<'r>(
    rules: impl Iterator<Item = &'r AccessRule>,
) -> Option<BTreeSet<String>> {
    let mut named = BTreeSet::new();
    for condition in rules.flat_map(|rule| &rule.all_of) {
        match condition {
            AccessCondition::Role(_)
            | AccessCondition::Context(_)
            | AccessCondition::Marking(_) => {}
            AccessCondition::Resource(resource) => {
                named.insert(resource.name.clone());
            }
            AccessCondition::Rel(_) | AccessCondition::Entitlement(_) => return None,
        }
    }
    Some(named)
}

fn both(
    one: Option<BTreeSet<String>>,
    other: Option<BTreeSet<String>>,
) -> Option<BTreeSet<String>> {
    let mut fields = one?;
    fields.extend(other?);
    Some(fields)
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
        let mut named = (!has_generic).then(BTreeSet::new);
        for (governor, docs) in &extracted.by_governor {
            if !model.is_a(name, governor) {
                continue;
            }
            if BTreeSet::contains(&conditional_governors, governor.as_str()) {
                row_conditional = true;
                let stated = named_fields(docs.iter().flat_map(|doc| &doc.rules));
                named = both(named, stated);
            }
            if docs.iter().any(|doc| doc.scoped_rules().next().is_some()) {
                reads.caller_scoped_types.insert(name.to_owned());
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
                    let stated = reads.row_conditional_types.remove(range);
                    let fields = both(
                        stated.unwrap_or_else(|| Some(BTreeSet::new())),
                        named.clone(),
                    );
                    let range = range.to_owned();
                    reads.row_conditional_types.insert(range, fields);
                }
            }
        }
    }
    (reads, layers)
}

pub struct DeclaredReads {
    governed: BTreeMap<String, TypeGovernance>,
    descendants: BTreeMap<String, Vec<String>>,
    row_conditional_types: BTreeMap<String, Option<BTreeSet<String>>>,
    caller_scoped_types: BTreeSet<String>,
    compiled: Vec<Option<Compiled>>,
    slice_compiled: Vec<Option<Compiled>>,
    generic_compiled: Option<Compiled>,
    generic_slice_compiled: Option<Compiled>,
}

impl std::fmt::Debug for DeclaredReads {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("DeclaredReads")
            .field("governed", &self.governed)
            .finish_non_exhaustive()
    }
}

impl DeclaredReads {
    #[must_use]
    pub fn none() -> Self {
        Self {
            governed: BTreeMap::new(),
            descendants: BTreeMap::new(),
            row_conditional_types: BTreeMap::new(),
            caller_scoped_types: BTreeSet::new(),
            compiled: Vec::new(),
            slice_compiled: Vec::new(),
            generic_compiled: None,
            generic_slice_compiled: None,
        }
    }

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

    pub fn compile_artifacts(artifacts: &[ArtifactEnvelope]) -> Result<Self, String> {
        let model =
            crate::kernel_set::kernel_model(artifacts).map_err(|error| format!("{error:?}"))?;
        let served = crate::kernel_set::prepare_action_model_for(&model, artifacts)
            .map_err(|refusal| refusal.explanation)?;
        Self::compile_model(&served, artifacts)
    }

    pub fn compile_set(canonical_set: &str) -> Result<Self, String> {
        Self::compile_artifacts(&crate::kernel_set::retained_artifacts(canonical_set)?)
    }

    pub fn compile_model(model: &Model, artifacts: &[ArtifactEnvelope]) -> Result<Self, String> {
        if let Some(reason) = crate::kernel_set::access_conflict(model, artifacts) {
            return Err(reason);
        }
        let types: Vec<_> = model.object_types().cloned().collect();
        let interfaces: Vec<_> = model.interfaces().cloned().collect();
        let mut schemas = AccessSchemas::new(&types, &interfaces, model.property_types(), &[]);
        let extracted = extract_read_rules(model, &interfaces, schemas.plain(), artifacts)?;
        let (mut reads, layers) = build_governance_layers(model, &types, &interfaces, &extracted);
        for layer in layers {
            let mut stages = RulesOnce::over(&mut schemas, Stage::compile);
            reads
                .compiled
                .push(compile_stage_pair(&mut stages, layer.clone(), false)?);
            reads
                .slice_compiled
                .push(compile_stage_pair(&mut stages, layer, true)?);
        }
        if !extracted.generic.is_empty() {
            let mut stages = RulesOnce::over(&mut schemas, Stage::compile);
            reads.generic_compiled =
                compile_stage_pair(&mut stages, extracted.generic.clone(), false)?;
            reads.generic_slice_compiled =
                compile_stage_pair(&mut stages, extracted.generic, true)?;
        }
        Ok(reads)
    }

    #[must_use]
    pub fn governs(&self, object_type: &str) -> bool {
        self.governed.contains_key(object_type)
    }

    #[must_use]
    pub fn is_row_independent(&self, object_type: &str) -> bool {
        !self.row_conditional_types.contains_key(object_type)
    }

    pub(crate) fn named_fields(&self, object_type: &str) -> Option<BTreeSet<String>> {
        let stated = self.row_conditional_types.get(object_type).cloned();
        stated.unwrap_or_else(|| Some(BTreeSet::new()))
    }

    #[must_use]
    pub fn is_caller_scoped(&self, object_type: &str) -> bool {
        self.caller_scoped_types.contains(object_type)
    }

    #[must_use]
    pub fn governs_range(&self, object_type: &str) -> bool {
        self.descendants.contains_key(object_type)
    }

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

    #[must_use]
    pub fn unconditional(&self, caller: &ReadCaller<'_>, access: &AccessRequest) -> bool {
        self.unconditional_with(false, caller, access)
    }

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
        let (layers, generic_compiled) = if allow_slice {
            (&self.slice_compiled, self.generic_slice_compiled.as_ref())
        } else {
            (&self.compiled, self.generic_compiled.as_ref())
        };
        let generic_allows = || {
            gov.generic
                && generic_compiled.is_some_and(|compiled| {
                    Self::permits_layer(
                        compiled,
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
                    Self::permits_layer(
                        compiled,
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
        compiled: &Compiled,
        caller: &ReadCaller<'_>,
        scope: &ScopeKey,
        (object_type, id, resource_scope): (&str, &str, &ScopeKey),
        capability: &str,
        stage: ReadStage<'_>,
    ) -> bool {
        let (policy, values) = match stage {
            ReadStage::Collection => (&compiled.collection, None),
            ReadStage::Row(values) => (&compiled.rows, Some(values)),
        };
        let Some(principal) = caller.principal(&policy.principal_attributes) else {
            return false;
        };
        let request = AccessRequest::new(
            &principal,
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
        crate::policy::with_request_entities(|memo| {
            policy
                .base
                .decide_with_direct_grant_using(
                    &request,
                    caller.subject_id,
                    principal.kind(),
                    scope,
                    &READ_CAPABILITIES,
                    memo,
                )
                .is_allow()
        })
    }
}

#[cfg(all(test, not(target_arch = "wasm32")))]
#[allow(clippy::unwrap_used, reason = "every drawn definition is well formed")]
mod shared_rules_tests {
    use super::{AccessIr, AccessSchemas, Arc, ObjectTypeDef, RulesOnce, Stage};
    use hegel::generators as gs;
    use serde_json::{Value, json};

    fn rule(tc: &hegel::TestCase, at: usize) -> Value {
        let one = |first: &str, second: &str| {
            let first_one = tc.draw(gs::booleans());
            json!(if first_one { first } else { second })
        };
        let mut all_of = vec![json!({"role": {"anyOf": [one("manager", "clerk")]}})];
        if one("yes", "no") == "yes" {
            let value = if one("yes", "no") == "yes" {
                json!({"principalAttribute": one("company", "subject_id")})
            } else {
                one("north", "south")
            };
            all_of.push(json!({"resource": {
                "name": one("company", "asked_by"), "op": one("eq", "ne"), "value": value
            }}));
        }
        let dimensions = if one("yes", "no") == "yes" {
            json!(["org"])
        } else {
            json!(["org", "environment"])
        };
        json!({"ruleId": format!("rule{at}"), "actions": ["norn.read"],
            "resourceType": one("floor.Expense", "floor.Note"),
            "scope": {"dimensions": dimensions}, "allOf": all_of})
    }

    #[hegel::test(crate::hegel_cases(100))]
    fn only_identical_rules_share_a_result_and_it_is_their_own(tc: hegel::TestCase) {
        let types = ["floor.Expense", "floor.Note"].map(|name| {
            serde_json::from_value::<ObjectTypeDef>(json!({"name": name, "properties": [
                {"id": "company", "type": {"kind": "text"}},
                {"id": "asked_by", "type": {"kind": "text"}}
            ]}))
            .unwrap()
        });
        let mut schemas = AccessSchemas::new(&types, &[], &[], &[]);
        let mut separate = AccessSchemas::new(&types, &[], &[], &[]);
        let mut shared = RulesOnce::over(&mut schemas, Stage::compile);
        let mut seen: Vec<(String, Arc<Stage>)> = Vec::new();
        for _ in 0..tc.draw(crate::ints::<usize>(2, 8)) {
            let rules: Vec<Value> = (0..tc.draw(crate::ints::<usize>(1, 2)))
                .map(|at| rule(&tc, at))
                .collect();
            let documents: Vec<AccessIr> = serde_json::from_value(json!([
                {"accessVersion": "0.1", "policyId": "floor.desk", "rules": rules}
            ]))
            .unwrap();
            let text = serde_json::to_string(&documents).unwrap();
            let alone = Stage::compile(&mut separate, &documents).unwrap();
            let stage = shared.compile(documents).unwrap();
            assert_eq!(
                stage.base.policy_set().to_cedar(),
                alone.base.policy_set().to_cedar()
            );
            assert_eq!(stage.principal_attributes, alone.principal_attributes);
            assert_eq!(stage.attributes, alone.attributes);
            for (other, earlier) in &seen {
                assert_eq!(Arc::ptr_eq(&stage, earlier), text == *other);
            }
            seen.push((text, stage));
        }
    }
}

#[cfg(all(test, not(target_arch = "wasm32")))]
mod named_fields_tests {
    use super::{AccessRule, both, named_fields};
    use serde_json::{Value, json};
    use std::collections::BTreeSet;

    fn conditions() -> [(Value, Option<&'static str>); 7] {
        let field = |name: &str| {
            json!({"resource": {"name": name, "op": "eq",
                "value": {"principalAttribute": "company"}}})
        };
        [
            (json!({"role": {"anyOf": ["manager"]}}), Some("")),
            (
                json!({"context": {"name": "hour", "op": "eq", "value": 9}}),
                Some(""),
            ),
            (json!({"marking": {"anyOf": ["sample.pay"]}}), Some("")),
            (field("company"), Some("company")),
            (field("asked_by"), Some("asked_by")),
            (json!({"rel": {"from": "resource", "role": "owner"}}), None),
            (json!({"entitlement": {"kind": "ownerOnly"}}), None),
        ]
    }

    #[test]
    fn a_rule_names_its_fields_or_counts_them_all() -> serde_json::Result<()> {
        let conditions = conditions();
        let sets = 1_usize << conditions.len();
        let domain =
            (0..sets).flat_map(|chosen| [(chosen, 0), (chosen, sets.wrapping_sub(chosen))]);
        norn_testkit::finite::check_oracle(domain, |(first, second)| {
            let rules = [first, second].map(|chosen| {
                let held = conditions.iter().enumerate();
                let held = held.filter(|(at, _)| chosen & (1 << at) != 0);
                held.map(|(_, held)| held).collect::<Vec<_>>()
            });
            let expected = |stated: &[&(Value, Option<&str>)]| -> Option<BTreeSet<String>> {
                let named: Option<BTreeSet<&str>> = stated.iter().map(|(_, name)| *name).collect();
                let named = named?.into_iter().filter(|name| !name.is_empty());
                Some(named.map(str::to_owned).collect())
            };
            let read = rules.each_ref().map(|stated| {
                let all_of: Vec<_> = stated.iter().map(|(condition, _)| condition).collect();
                serde_json::from_value::<AccessRule>(json!({
                    "ruleId": "rule", "actions": ["norn.read"], "resourceType": "sample.Card",
                    "scope": {"dimensions": ["org"]}, "allOf": all_of
                }))
            });
            let [one, other] = read;
            let (one, other) = (one?, other?);
            let all = rules.concat();
            assert_eq!(named_fields([&one, &other].into_iter()), expected(&all));
            let apart = [&one, &other].map(|rule| named_fields(std::iter::once(rule)));
            let [one, other] = apart;
            assert_eq!(both(one, other), expected(&all));
            Ok(())
        })
    }
}

#[cfg(test)]
mod caller_projection_tests {
    use super::{CedarPrincipalAttribute, ReadCaller};
    use norn_kernel::authz::AttrValue;
    use std::collections::BTreeMap;

    #[test]
    fn legacy_subject_id_attribute_never_overrides_verified_subject() {
        let attributes = BTreeMap::from([
            (
                "subject_id".to_owned(),
                AttrValue::String("forged".to_owned()),
            ),
            ("is_admin".to_owned(), AttrValue::Bool(true)),
        ]);
        let caller = ReadCaller {
            subject_id: "user:verified",
            roles: &[],
            actor_kind: "user",
            attributes: &attributes,
            verified: true,
        };
        let expected = BTreeMap::from([
            ("subject_id".to_owned(), CedarPrincipalAttribute::String),
            (
                "verified_subject".to_owned(),
                CedarPrincipalAttribute::String,
            ),
            ("is_admin".to_owned(), CedarPrincipalAttribute::Bool),
        ]);
        let projected = caller.projected_attributes(&expected);
        assert_eq!(
            projected.get("subject_id"),
            Some(&AttrValue::String("user:verified".to_owned()))
        );
        assert_eq!(projected.get("is_admin"), Some(&AttrValue::Bool(true)));
        assert_eq!(
            projected.get("verified_subject"),
            projected.get("subject_id")
        );
        let asserted = ReadCaller {
            verified: false,
            ..caller.clone()
        };
        let projected = asserted.projected_attributes(&expected);
        assert!(projected.contains_key("subject_id"));
        assert!(!projected.contains_key("verified_subject"));

        let wrong_type = BTreeMap::from([("subject_id".to_owned(), CedarPrincipalAttribute::Bool)]);
        assert!(
            !caller
                .projected_attributes(&wrong_type)
                .contains_key("subject_id")
        );
    }
}

#[cfg(all(test, not(target_arch = "wasm32")))]
mod read_independence_tests {
    use super::{DeclaredReads, READ_ACTION, ReadCaller, ReadStage, SLICE_READ_ACTION};
    use super::{read_capability_name, row_attributes};
    use crate::authz::ReadCapability;
    use norn_ir::{ArtifactEnvelope, RuntimeObject, RuntimeValue};
    use norn_kernel::authz::ScopeKey;
    use serde_json::{Value, json};
    use std::collections::{BTreeMap, BTreeSet};

    struct DrawnRule {
        has_read: bool,
        unconditional: bool,
        roles: Vec<&'static str>,
    }

    fn card_entity() -> Value {
        json!({
            "irVersion": "0.1",
            "artifactId": "sample.Card.entity",
            "kind": "entity",
            "name": "Card",
            "namespace": "sample",
            "scope": {},
            "version": "1.0.0",
            "lifecycle": "draft",
            "provenance": {"source": "authoring_sdk"},
            "dependencies": [],
            "payload": {
                "entityVersion": "2.0",
                "objectType": {
                    "name": "sample.Card",
                    "properties": [
                        {
                            "id": "status",
                            "type": {"kind": "text"},
                            "constraints": {"maxLength": 40}
                        }
                    ]
                }
            }
        })
    }

    fn draw_rule(
        tc: &hegel::TestCase,
        policy_index: usize,
        rule_index: usize,
    ) -> (Value, DrawnRule) {
        let action_kind = tc.draw(crate::ints::<u8>(0, 2));
        let (actions, has_read): (Vec<&str>, bool) = match action_kind {
            0 => (vec![READ_ACTION], true),
            1 => (vec![SLICE_READ_ACTION], false),
            _ => (vec![READ_ACTION, SLICE_READ_ACTION], true),
        };
        let roles: Vec<&'static str> = match tc.draw(crate::ints::<u8>(0, 2)) {
            0 => vec!["clerk"],
            1 => vec!["auditor"],
            _ => vec!["clerk", "auditor"],
        };
        let cond_kind = tc.draw(crate::ints::<u8>(0, 2));
        let mut all_of = vec![json!({"role": {"anyOf": roles}})];
        let unconditional = match cond_kind {
            0 => true,
            1 => {
                all_of.push(json!({
                    "resource": {"name": "status", "op": "eq", "value": "closed"}
                }));
                false
            }
            _ => {
                all_of.push(json!({
                    "resource": {"name": "status", "op": "eq", "value": "open"}
                }));
                false
            }
        };
        let wire = json!({
            "ruleId": format!("r_{policy_index}_{rule_index}"),
            "actions": actions,
            "resourceType": "sample.Card",
            "scope": {"dimensions": ["org"]},
            "allOf": all_of
        });
        (
            wire,
            DrawnRule {
                has_read,
                unconditional,
                roles,
            },
        )
    }

    #[hegel::test(crate::hegel_cases(64))]
    fn an_independent_type_answers_the_same_for_every_record(tc: hegel::TestCase) {
        let policy_count = tc.draw(crate::ints::<usize>(1, 3));
        let mut raw = vec![card_entity()];
        let mut drawn = Vec::new();
        for policy_index in 0..policy_count {
            let rule_count = tc.draw(crate::ints::<usize>(1, 3));
            let mut rules = Vec::with_capacity(rule_count);
            for rule_index in 0..rule_count {
                let (wire, info) = draw_rule(&tc, policy_index, rule_index);
                rules.push(wire);
                drawn.push(info);
            }
            let policy_id = format!("sample.policy_{policy_index}");
            raw.push(json!({
                "irVersion": "0.1",
                "artifactId": policy_id,
                "kind": "policy",
                "name": format!("policy_{policy_index}"),
                "namespace": "sample",
                "scope": {},
                "version": "1.0.0",
                "lifecycle": "draft",
                "provenance": {"source": "system"},
                "dependencies": [],
                "payload": {
                    "accessVersion": "0.1",
                    "policyId": policy_id,
                    "rules": rules
                }
            }));
        }

        let artifacts: Vec<ArtifactEnvelope> = match serde_json::from_value(Value::Array(raw)) {
            Ok(artifacts) => artifacts,
            Err(error) => {
                assert_eq!(error.to_string(), "");
                return;
            }
        };
        let reads = match DeclaredReads::compile_artifacts(&artifacts) {
            Ok(reads) => reads,
            Err(error) => {
                assert_eq!(error, "");
                return;
            }
        };

        let broad_read_roles: BTreeSet<&str> = drawn
            .iter()
            .filter(|rule| rule.unconditional && rule.has_read)
            .flat_map(|rule| rule.roles.iter().copied())
            .collect();
        let broad_any_roles: BTreeSet<&str> = drawn
            .iter()
            .filter(|rule| rule.unconditional)
            .flat_map(|rule| rule.roles.iter().copied())
            .collect();
        let expected_independent = drawn.iter().filter(|rule| !rule.unconditional).all(|rule| {
            rule.roles.iter().all(|role| {
                if rule.has_read {
                    broad_read_roles.contains(role)
                } else {
                    broad_any_roles.contains(role)
                }
            })
        });
        let actual_independent = reads.is_row_independent("sample.Card");
        assert_eq!(actual_independent, expected_independent);
        let named = (!expected_independent).then(|| "status".to_owned());
        let named: BTreeSet<_> = named.into_iter().collect();
        assert_eq!(reads.named_fields("sample.Card"), Some(named));

        if actual_independent {
            let scope = ScopeKey {
                org: "org_demo".to_owned(),
                tenant: None,
                workspace: None,
                environment: None,
                business_unit: None,
            };
            let open = row_attributes(&RuntimeObject::from([(
                "status".to_owned(),
                RuntimeValue::String("open".to_owned()),
            )]));
            let closed = row_attributes(&RuntimeObject::from([(
                "status".to_owned(),
                RuntimeValue::String("closed".to_owned()),
            )]));
            let empty = BTreeMap::new();
            let capability = read_capability_name(ReadCapability::Values);
            for role_set in [
                Vec::new(),
                vec!["clerk".to_owned()],
                vec!["auditor".to_owned()],
                vec!["clerk".to_owned(), "auditor".to_owned()],
            ] {
                let caller = ReadCaller {
                    subject_id: "user:alice",
                    roles: &role_set,
                    actor_kind: "user",
                    attributes: &empty,
                    verified: true,
                };
                let on_open = reads.permits(
                    &caller,
                    Some(&scope),
                    ("sample.Card", "card-1", &scope),
                    capability,
                    ReadStage::Row(&open),
                );
                let on_closed = reads.permits(
                    &caller,
                    Some(&scope),
                    ("sample.Card", "card-2", &scope),
                    capability,
                    ReadStage::Row(&closed),
                );
                assert_eq!(on_open, on_closed);
            }
        }
    }
}
