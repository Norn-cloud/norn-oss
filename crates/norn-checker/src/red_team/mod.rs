mod admission;
mod read_scope;
mod reads;
mod scope;
mod settlement;
mod sod;
mod write_policies;
mod writes;

pub(crate) use admission::check_admission;
pub use admission::{
    RED_TEAM_ANALYSIS_INCOMPLETE, RED_TEAM_EXTENSION, RED_TEAM_INVALID_WAIVER,
    RED_TEAM_MISSING_READ_POLICY, RED_TEAM_MISSING_WRITE_POLICY, RED_TEAM_SCOPE_CONFINEMENT,
    RED_TEAM_SELF_RATIFIABLE_TRANSITION, RED_TEAM_UNAUTHENTICATED_SETTLEMENT,
};

pub use read_scope::ReadScopeBroaderThanWriteFinding;
pub use write_policies::MissingWritePolicyFinding;

use std::collections::{BTreeMap, BTreeSet};

use norn_datalog::{Atom, Facts, Predicate, RelationKind, Term, Value};
use norn_ir::access::{AccessCondition, AccessRule};
use norn_ir::{
    AccessIr, ActionRoot, ArtifactEnvelope, ArtifactPayload, ENTITY_IR_V2_VERSION, EntityRoot,
    InterfaceDef, Lifecycle, ObjectTypeDef, PolicyRoot, Property,
};
use serde_json::{Map, Value as JsonValue, json};

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub struct ScopeConfinementFinding {
    pub rule_id: String,
    pub role: String,
    pub action_id: String,
    pub resource_type: String,
    pub missing_attribute: String,
}

impl ScopeConfinementFinding {
    fn to_json_value(&self) -> JsonValue {
        json!({
            "ruleId": self.rule_id,
            "role": self.role,
            "actionId": self.action_id,
            "resourceType": self.resource_type,
            "missingAttribute": self.missing_attribute,
        })
    }
}

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub struct UnauthenticatedSettlementFinding {
    pub action_id: String,
    pub object_type: String,
    pub transition_id: String,
}

impl UnauthenticatedSettlementFinding {
    fn to_json_value(&self) -> JsonValue {
        json!({
            "actionId": self.action_id,
            "objectType": self.object_type,
            "transitionId": self.transition_id,
        })
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum SodClassification {
    UnspecifiedPolicy,
    UnprovenPath,
    DemonstratedViolation,
}

impl SodClassification {
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::UnspecifiedPolicy => "unspecified_policy",
            Self::UnprovenPath => "unproven_path",
            Self::DemonstratedViolation => "demonstrated_violation",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub struct SelfRatifiableFinding {
    pub role: String,
    pub action_id: String,
    pub object_type: String,
    pub transition_id: String,
    pub lifecycle: String,
    pub unguarded_prefix: Option<Vec<String>>,
    pub state_path: Vec<String>,
    pub sensitivity: &'static str,
    pub classification: SodClassification,
    pub reason: String,
}

impl SelfRatifiableFinding {
    fn to_json_value(&self) -> JsonValue {
        json!({
            "role": self.role,
            "actionId": self.action_id,
            "objectType": self.object_type,
            "transitionId": self.transition_id,
            "lifecycle": self.lifecycle,
            "unguardedPrefix": self.unguarded_prefix,
            "statePath": self.state_path,
            "sensitivity": self.sensitivity,
            "classification": self.classification.as_str(),
            "reason": self.reason,
        })
    }
}

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub struct UnconstrainedWriteFinding {
    pub action_id: String,
    pub object_type: String,
    pub property: String,
}

impl UnconstrainedWriteFinding {
    fn to_json_value(&self) -> JsonValue {
        json!({
            "actionId": self.action_id,
            "objectType": self.object_type,
            "property": self.property,
        })
    }
}

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub struct MissingReadPolicyFinding {
    pub object_type: String,
    pub reasons: Vec<String>,
}

impl MissingReadPolicyFinding {
    fn to_json_value(&self) -> JsonValue {
        json!({
            "objectType": self.object_type,
            "reasons": self.reasons,
        })
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct RedTeamReport {
    pub scope_confinement: Vec<ScopeConfinementFinding>,
    pub unauthenticated_settlements: Vec<UnauthenticatedSettlementFinding>,
    pub self_ratifiable_transitions: Vec<SelfRatifiableFinding>,
    pub unconstrained_writes: Vec<UnconstrainedWriteFinding>,
    pub missing_read_policies: Vec<MissingReadPolicyFinding>,
    pub missing_write_policies: Vec<MissingWritePolicyFinding>,
    pub read_scope_broader_than_write: Vec<ReadScopeBroaderThanWriteFinding>,
    pub evaluation_errors: Vec<String>,
    pub decode_errors: Vec<String>,
}

impl RedTeamReport {
    #[must_use]
    pub fn is_complete(&self) -> bool {
        self.evaluation_errors.is_empty() && self.decode_errors.is_empty()
    }

    #[must_use]
    pub fn to_json_value(&self) -> JsonValue {
        let mut map = Map::new();
        map.insert(
            "scopeConfinement".to_owned(),
            JsonValue::Array(
                self.scope_confinement
                    .iter()
                    .map(ScopeConfinementFinding::to_json_value)
                    .collect(),
            ),
        );
        map.insert(
            "unauthenticatedSettlements".to_owned(),
            JsonValue::Array(
                self.unauthenticated_settlements
                    .iter()
                    .map(UnauthenticatedSettlementFinding::to_json_value)
                    .collect(),
            ),
        );
        map.insert(
            "selfRatifiableTransitions".to_owned(),
            JsonValue::Array(
                self.self_ratifiable_transitions
                    .iter()
                    .map(SelfRatifiableFinding::to_json_value)
                    .collect(),
            ),
        );
        map.insert(
            "unconstrainedWrites".to_owned(),
            JsonValue::Array(
                self.unconstrained_writes
                    .iter()
                    .map(UnconstrainedWriteFinding::to_json_value)
                    .collect(),
            ),
        );
        map.insert("rogueBlastRadius".to_owned(), json!([]));
        map.insert(
            "missingReadPolicies".to_owned(),
            JsonValue::Array(
                self.missing_read_policies
                    .iter()
                    .map(MissingReadPolicyFinding::to_json_value)
                    .collect(),
            ),
        );
        map.insert(
            "missingWritePolicies".to_owned(),
            JsonValue::Array(
                self.missing_write_policies
                    .iter()
                    .map(MissingWritePolicyFinding::to_json_value)
                    .collect(),
            ),
        );
        map.insert(
            "readScopeBroaderThanWrite".to_owned(),
            JsonValue::Array(
                self.read_scope_broader_than_write
                    .iter()
                    .map(ReadScopeBroaderThanWriteFinding::to_json_value)
                    .collect(),
            ),
        );
        if !self.evaluation_errors.is_empty() {
            map.insert("evaluationErrors".to_owned(), json!(self.evaluation_errors));
        }
        if !self.decode_errors.is_empty() {
            map.insert("decodeErrors".to_owned(), json!(self.decode_errors));
        }
        JsonValue::Object(map)
    }
}

pub(super) fn s(text: &str) -> Value {
    Value::Text(text.to_owned())
}

pub(super) fn atom(predicate: &str, vars: &[&str]) -> Atom {
    Atom {
        predicate: predicate.to_owned(),
        terms: vars
            .iter()
            .map(|name| Term::Variable((*name).to_owned()))
            .collect(),
    }
}

pub(super) fn pred(name: &str, arity: usize, kind: RelationKind) -> Predicate {
    Predicate {
        name: name.to_owned(),
        arity,
        kind,
    }
}

pub(super) fn push_fact(facts: &mut Facts, pred_name: &str, tuple: Vec<Value>) {
    facts.entry(pred_name.to_owned()).or_default().push(tuple);
}

pub(super) fn as_str(val: &Value) -> &str {
    match val {
        Value::Text(text) => text.as_str(),
        Value::Bool(_) | Value::Scope(_) => "",
    }
}

pub(super) const V2_EXT_KEY: &str = "norn.v2/1.0.0";

pub(crate) struct ExtractedSet {
    pub(crate) object_types: BTreeMap<String, ObjectTypeDef>,
    pub(crate) entity_v2_extensions: BTreeMap<String, norn_ir::JsonValue>,
    pub(crate) interfaces: BTreeMap<String, InterfaceDef>,
    pub(crate) actions: Vec<ActionRoot>,
    observed_types: Option<BTreeSet<String>>,
    pub(crate) policies: Vec<AccessIr>,
    pub(crate) decode_errors: Vec<String>,
}

pub(crate) fn extract_set<'a>(
    artifacts: impl IntoIterator<Item = &'a ArtifactEnvelope>,
) -> ExtractedSet {
    let mut object_types = BTreeMap::new();
    let mut entity_v2_extensions = BTreeMap::new();
    let mut interfaces = BTreeMap::new();
    let mut actions = Vec::new();
    let mut policies = Vec::new();
    let mut decode_errors = Vec::new();
    for artifact in artifacts {
        match &artifact.payload {
            ArtifactPayload::Entity(entity)
                if entity
                    .0
                    .get("entityVersion")
                    .and_then(norn_ir::JsonValue::as_str)
                    == Some(ENTITY_IR_V2_VERSION) =>
            {
                match crate::ir_json::decode_entity_root_ir(&entity.0) {
                    Ok(EntityRoot::V2(root)) => {
                        let ty = root.object_type;
                        let name = ty.name.as_str().to_owned();
                        if let Some(v2_ext) =
                            root.extensions.as_ref().and_then(|ext| ext.get(V2_EXT_KEY))
                        {
                            entity_v2_extensions.insert(name.clone(), v2_ext.clone());
                        }
                        object_types.insert(name, ty);
                    }
                    Ok(EntityRoot::V2Interface(iface)) => {
                        interfaces
                            .insert(iface.interface.name.as_str().to_owned(), iface.interface);
                    }
                    Ok(
                        EntityRoot::V2Extension(_)
                        | EntityRoot::V2PropertyTypes(_)
                        | EntityRoot::V2Markings(_),
                    ) => {}
                    Err(err) => decode_errors.push(format!("{}: {err}", artifact.artifact_id)),
                }
            }
            ArtifactPayload::Action(action) => {
                match crate::ir_json::decode_action_root_ir(&action.0) {
                    Ok(root) => actions.push(root),
                    Err(err) => decode_errors.push(format!("{}: {err}", artifact.artifact_id)),
                }
            }
            ArtifactPayload::Policy(_) => {
                match crate::ir_json::decode_policy_root_ir(artifact.payload.as_object_map()) {
                    Ok(PolicyRoot::Access(access)) => {
                        policies.push(access);
                    }
                    Ok(PolicyRoot::Obligations(_) | PolicyRoot::Approval(_)) => {}
                    Err(err) => decode_errors.push(format!("{}: {err}", artifact.artifact_id)),
                }
            }
            ArtifactPayload::Entity(_)
            | ArtifactPayload::Relation(_)
            | ArtifactPayload::Rule(_)
            | ArtifactPayload::Connector(_)
            | ArtifactPayload::Widget(_)
            | ArtifactPayload::Customization(_)
            | ArtifactPayload::Setting(_)
            | ArtifactPayload::BusinessPack(_)
            | ArtifactPayload::Derived(_)
            | ArtifactPayload::SourceSchema(_)
            | ArtifactPayload::Mapping(_)
            | ArtifactPayload::Law(_)
            | ArtifactPayload::DefinedConcept(_)
            | ArtifactPayload::Labels(_)
            | ArtifactPayload::Model(_)
            | ArtifactPayload::Membership(_) => {}
        }
    }
    decode_errors.sort();
    ExtractedSet {
        observed_types: Some(BTreeSet::new()),
        object_types,
        entity_v2_extensions,
        interfaces,
        actions,
        policies,
        decode_errors,
    }
}

pub(crate) fn v2_json_get<'a>(
    value: &'a norn_ir::JsonValue,
    key: &str,
) -> Option<&'a norn_ir::JsonValue> {
    value.as_object()?.get(key)
}

pub(crate) fn v2_json_str<'a>(value: &'a norn_ir::JsonValue, key: &str) -> Option<&'a str> {
    v2_json_get(value, key)?.as_string()
}

pub(crate) fn v2_json_array<'a>(
    value: &'a norn_ir::JsonValue,
    key: &str,
) -> &'a [norn_ir::JsonValue] {
    v2_json_get(value, key)
        .and_then(norn_ir::JsonValue::as_array)
        .unwrap_or_default()
}

pub(crate) fn json_usize(value: &norn_ir::JsonValue) -> Option<usize> {
    let norn_ir::JsonValue::Number(num) = value else {
        return None;
    };
    if let Some(int) = crate::ir_json::exact_f64_i64(*num) {
        return usize::try_from(int).ok();
    }
    let text = num.to_string();
    text.strip_suffix(".0")
        .unwrap_or(&text)
        .parse::<usize>()
        .ok()
}

pub(crate) fn action_v2_ext(action: &ActionRoot) -> Option<&norn_ir::JsonValue> {
    action.extensions.as_ref()?.get(V2_EXT_KEY)
}

pub(crate) fn action_v2_decl(action: &ActionRoot) -> Option<&norn_ir::JsonValue> {
    v2_json_get(action_v2_ext(action)?, "action")
}

pub(crate) fn action_v2_commands(action: &ActionRoot) -> &[norn_ir::JsonValue] {
    let from_decl = action_v2_decl(action).map_or_default(|d| v2_json_array(d, "commands"));
    if !from_decl.is_empty() {
        return from_decl;
    }
    action_v2_ext(action).map_or_default(|ext| v2_json_array(ext, "commands"))
}

pub(super) fn action_v2_accepts_receipt(action: &ActionRoot) -> bool {
    let non_null = |val: Option<&norn_ir::JsonValue>| {
        val.is_some_and(|v| !matches!(v, norn_ir::JsonValue::Null))
    };
    non_null(action_v2_decl(action).and_then(|decl| v2_json_get(decl, "acceptReceipt")))
        || non_null(action_v2_ext(action).and_then(|ext| v2_json_get(ext, "acceptReceipt")))
}

pub(super) fn v2_written_enum_state(rule: &norn_ir::JsonValue) -> Option<&str> {
    if let Some(body) = v2_json_get(rule, "program").and_then(|p| v2_json_get(p, "body"))
        && let Some(result) = v2_json_get(body, "result").and_then(json_usize)
        && let Some(bound) = v2_json_array(body, "lets")
            .iter()
            .find(|entry| v2_json_get(entry, "id").and_then(json_usize) == Some(result))
        && let Some(op) = v2_json_get(bound, "op")
        && v2_json_str(op, "kind") == Some("const")
        && let Some(val) = v2_json_get(op, "value")
        && v2_json_str(val, "kind") == Some("enum")
        && let Some(state) = v2_json_str(val, "value")
    {
        Some(state)
    } else {
        None
    }
}

pub(crate) fn v2_action_transitions(
    set: &ExtractedSet,
    action: &ActionRoot,
) -> Vec<(String, String, String)> {
    let mut out = BTreeSet::new();
    let action_local = action
        .action_id
        .rsplit_once('.')
        .map_or(action.action_id.as_str(), |(_, local)| local);
    if let Some(v2_action) = action_v2_decl(action) {
        let produced: BTreeSet<&str> = v2_json_get(v2_action, "contract")
            .map_or_default(|contract| v2_json_array(contract, "bindings"))
            .iter()
            .filter(|b| v2_json_str(b, "mode") == Some("produce"))
            .filter_map(|b| v2_json_str(b, "name"))
            .collect();
        for write in v2_json_array(v2_action, "writes") {
            if v2_json_str(write, "binding").is_some_and(|b| BTreeSet::contains(&produced, b)) {
                continue;
            }
            let (Some(object_type), Some(property)) = (
                v2_json_str(write, "objectType"),
                v2_json_str(write, "property"),
            ) else {
                continue;
            };
            let Some(ty) = set.object_types.get(object_type) else {
                continue;
            };
            let target_state = v2_json_get(write, "rule").and_then(v2_written_enum_state);
            for lc in effective_object_lifecycles(set, ty) {
                if lc.property.as_str() != property {
                    continue;
                }
                let mut exact = None;
                let mut fallback = Vec::new();
                for tr in &lc.transitions {
                    if target_state.is_none_or(|state| tr.to == state) {
                        if tr.id.as_str() == action_local && exact.is_none() {
                            exact = Some(tr.id.as_str());
                        }
                        fallback.push(tr.id.as_str());
                    }
                }
                if let Some(tr_id) = exact {
                    out.insert((
                        object_type.to_owned(),
                        property.to_owned(),
                        tr_id.to_owned(),
                    ));
                } else {
                    for tr_id in fallback {
                        out.insert((
                            object_type.to_owned(),
                            property.to_owned(),
                            tr_id.to_owned(),
                        ));
                    }
                }
            }
        }
    }
    let explicit_containers = [action_v2_decl(action), action_v2_ext(action)];
    for container in explicit_containers.into_iter().flatten() {
        for tr in v2_json_array(container, "stateTransitions") {
            let Some(object_type) =
                v2_json_str(tr, "objectType").or_else(|| v2_json_str(tr, "objectKind"))
            else {
                continue;
            };
            let property = v2_json_str(tr, "lifecycle")
                .or_else(|| v2_json_str(tr, "property"))
                .unwrap_or("status");
            if let Some(id) = v2_json_str(tr, "transition")
                .or_else(|| v2_json_str(tr, "transitionId"))
                .or_else(|| v2_json_str(tr, "id"))
            {
                out.insert((object_type.to_owned(), property.to_owned(), id.to_owned()));
            } else if let Some(to) = v2_json_str(tr, "to")
                && let Some(ty) = set.object_types.get(object_type)
            {
                for lc in effective_object_lifecycles(set, ty) {
                    if lc.property.as_str() == property {
                        for lc_tr in lc.transitions.iter().filter(|entry| entry.to == to) {
                            out.insert((
                                object_type.to_owned(),
                                property.to_owned(),
                                lc_tr.id.as_str().to_owned(),
                            ));
                        }
                    }
                }
            }
        }
    }
    out.into_iter().collect()
}

fn parent_object_type<'a>(
    set: &'a ExtractedSet,
    def: &'a ObjectTypeDef,
) -> Option<&'a ObjectTypeDef> {
    let parent_name = def
        .extends
        .as_ref()
        .map(norn_ir::ObjectTypeName::as_str)
        .or_else(|| {
            set.entity_v2_extensions
                .get(def.name.as_str())
                .and_then(|ext| v2_json_get(ext, "object"))
                .and_then(|obj| v2_json_str(obj, "extends"))
        })?;
    set.object_types.get(parent_name)
}

pub(crate) fn effective_object_properties<'a>(
    set: &'a ExtractedSet,
    ty: &'a ObjectTypeDef,
) -> Vec<&'a Property> {
    let mut seen = BTreeSet::new();
    let mut out = Vec::new();
    let mut visited = BTreeSet::new();
    let mut current = Some(ty);
    while let Some(def) = current {
        if !visited.insert(def.name.as_str()) {
            break;
        }
        for prop in &def.properties {
            if seen.insert(prop.id.as_str()) {
                out.push(prop);
            }
        }
        current = parent_object_type(set, def);
    }
    out
}

pub(crate) fn effective_object_lifecycles<'a>(
    set: &'a ExtractedSet,
    ty: &'a ObjectTypeDef,
) -> Vec<&'a Lifecycle> {
    let mut seen = BTreeSet::new();
    let mut out = Vec::new();
    let mut visited = BTreeSet::new();
    let mut current = Some(ty);
    while let Some(def) = current {
        if !visited.insert(def.name.as_str()) {
            break;
        }
        for lc in &def.lifecycles {
            if seen.insert(lc.property.as_str()) {
                out.push(lc);
            }
        }
        current = parent_object_type(set, def);
    }
    out
}

pub(crate) fn type_governed_subjects(set: &ExtractedSet, ty: &ObjectTypeDef) -> BTreeSet<String> {
    let mut subjects = BTreeSet::new();
    let mut visited = BTreeSet::new();
    let mut current = Some(ty);
    while let Some(def) = current {
        if !visited.insert(def.name.as_str()) {
            break;
        }
        subjects.insert(def.name.as_str().to_owned());
        for iface_name in &def.implements {
            subjects.insert(iface_name.as_str().to_owned());
            if let Some(iface) = set.interfaces.get(iface_name.as_str()) {
                for owner in iface.contract_owners(|name| set.interfaces.get(name.as_str())) {
                    subjects.insert(owner.name.as_str().to_owned());
                }
            }
        }
        current = parent_object_type(set, def);
    }
    subjects
}

pub(super) fn effective_object_key_props<'a>(
    set: &'a ExtractedSet,
    ty: &'a ObjectTypeDef,
) -> BTreeSet<&'a str> {
    let mut keys = BTreeSet::new();
    let mut visited = BTreeSet::new();
    let mut current = Some(ty);
    while let Some(def) = current {
        if !visited.insert(def.name.as_str()) {
            break;
        }
        for id in &def.identity {
            for prop in &id.properties {
                keys.insert(prop.as_str());
            }
        }
        current = parent_object_type(set, def);
    }
    keys
}

pub(super) fn effective_protected_props<'a>(
    set: &'a ExtractedSet,
    ty: &'a ObjectTypeDef,
) -> BTreeSet<&'a str> {
    let mut protected = BTreeSet::new();
    let mut visited = BTreeSet::new();
    let mut current = Some(ty);
    while let Some(def) = current {
        if !visited.insert(def.name.as_str()) {
            break;
        }
        for prop in &def.properties {
            if prop.protected {
                protected.insert(prop.id.as_str());
            }
        }
        current = parent_object_type(set, def);
    }
    protected
}

pub(super) fn collect_rule_roles(rule: &AccessRule) -> Vec<String> {
    let mut roles = Vec::new();
    for cond in &rule.all_of {
        if let AccessCondition::Role(role) = cond {
            roles.extend(role.any_of.iter().cloned());
        }
    }
    roles
}

pub(super) fn is_principal_identity_attr(name: &str) -> bool {
    let lower = name.to_ascii_lowercase();
    matches!(
        lower.as_str(),
        "id" | "subject_id"
            | norn_ir::access_scope::SUBJECT_OPERAND
            | "subjectid"
            | "actor_id"
            | "actorid"
            | "user_id"
            | "userid"
            | "principal_id"
            | "principalid"
    )
}

#[must_use]
pub fn analyze_red_team<'a>(
    artifacts: impl IntoIterator<Item = &'a ArtifactEnvelope>,
) -> RedTeamReport {
    let mut invalid_counts = Vec::new();
    let mut report = analyze_with_contracts(artifacts, &mut invalid_counts);
    report.evaluation_errors.extend(
        invalid_counts
            .into_iter()
            .map(|(id, reason)| format!("{id}: {reason}")),
    );
    report
}

fn analyze_with_contracts<'a>(
    artifacts: impl IntoIterator<Item = &'a ArtifactEnvelope>,
    invalid_counts: &mut Vec<(String, String)>,
) -> RedTeamReport {
    let set = extract_set(artifacts);
    let mut evaluation_errors = Vec::new();
    let scope_confinement = scope::run_scope_confinement(&set, &mut evaluation_errors);
    let unauthenticated_settlements =
        settlement::run_external_settlement_check(&set, &mut evaluation_errors);
    let self_ratifiable_transitions =
        sod::run_sod_reachability(&set, &mut evaluation_errors, invalid_counts);
    let unconstrained_writes = Vec::new();
    let missing_read_policies = reads::collect_missing_read_policies(&set);
    let missing_write_policies = write_policies::collect_missing_write_policies(&set);
    let read_scope_broader_than_write = read_scope::collect_read_scope_broader_than_write(&set);
    RedTeamReport {
        scope_confinement,
        unauthenticated_settlements,
        self_ratifiable_transitions,
        unconstrained_writes,
        missing_read_policies,
        missing_write_policies,
        read_scope_broader_than_write,
        evaluation_errors,
        decode_errors: set.decode_errors,
    }
}
