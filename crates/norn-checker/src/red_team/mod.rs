//! Terminating `norn-datalog` red-team analysis + unconstrained-write report (`RED-TEAM-1`).
//!
//! Runs purely on admitted IR (zero IO, guaranteed termination via stratified
//! function-free Datalog over the finite artifact domain).
//!
//! 1. **Scope Confinement** (`scope_confinement`): a role that uses a set-scope
//!    attribute (`in principalAttribute(Attr)`) on at least one rule, yet holds
//!    another rule grant without checking `Attr` (or an explicit `eq` self-scope)
//!    on a resource type that carries the scoped property (catches branch/warehouse
//!    hopping, keyed per `rule_id` so one scoped rule can never mask an unscoped rule).
//! 2. **Unauthenticated External Settlement** (`unauthenticated_settlements`):
//!    an action firing a `mode: "fact"` or event-triggered transition on an entity
//!    (or ancestor) with declared external `events` or outbound `commands` without
//!    `acceptReceipt`.
//! 3. **Self-Ratifiable Lifecycle Transition** (`self_ratifiable_transitions`):
//!    recursive Datalog reachability finding any `fire_transition` action
//!    reaching a completed, immutable or v2 terminal state without crossing an `SoD` gate
//!    where one role can both create the object and fire the transition without
//!    `independentOf` or per-rule `SoD` on a `protected` property.
//! 4. **Unconstrained Caller Writes** (`unconstrained_writes`): stored
//!    non-identity, non-lifecycle, non-`protected` properties (including inherited
//!    properties) written directly from caller input in an `upsert_input_object`
//!    with zero `Enforced` `LawIR`, `Invariant`, `preconditions`, or `derive`
//!    referencing them.
//! 5. **Missing Write Policies** (`missing_write_policies`): mutations of
//!    governed or stateful entities without declared access coverage.
//! 6. **Read Scope Broader Than Write** (`read_scope_broader_than_write`): read
//!    grants missing restrictions shared by every declared write grant for the
//!    role on the same resource type.
//!
//! Fail-closed completeness: any Datalog evaluation error (budget exhaustion,
//! non-NFC constant) or undecodable artifact envelope is recorded explicitly in
//! [`RedTeamReport::evaluation_errors`] / [`RedTeamReport::decode_errors`] rather
//! than silently returning empty findings.

mod admission;
pub mod governance;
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

pub use governance::{
    DelegationSelfRatifyFinding, GoalCascadeInversionFinding, GovernanceAuditReport,
    GovernanceGraphFacts, HierarchyCoiFinding, RoguePrincipalBlastRadius, analyze_governance_graph,
    evaluate_governance_program, governance_coi_program,
};
pub use read_scope::ReadScopeBroaderThanWriteFinding;
pub use write_policies::MissingWritePolicyFinding;

use std::collections::{BTreeMap, BTreeSet};

use norn_datalog::{Atom, Facts, Predicate, RelationKind, Term, Value};
use norn_ir::access::{AccessCondition, AccessRule};
use norn_ir::{
    AccessIr, ActionRoot, ArtifactEnvelope, ArtifactPayload, EntityRoot, InterfaceDef, LawIR,
    Lifecycle, ObjectTypeDef, PolicyRoot, Property,
};
use serde_json::{Map, Value as JsonValue, json};

/// Role granted access to an entity/action without its declared scope attribute.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub struct ScopeConfinementFinding {
    /// Policy rule id holding the unconstrained grant.
    pub rule_id: String,
    /// Scoped role holding the unconstrained grant.
    pub role: String,
    /// Action id granted without the scope predicate.
    pub action_id: String,
    /// Target resource type on the unconstrained rule.
    pub resource_type: String,
    /// Principal set attribute checked on other rules for this role.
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

/// External `mode: "fact"` transition callable without `acceptReceipt`.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub struct UnauthenticatedSettlementFinding {
    /// Action id firing the `mode: "fact"` transition.
    pub action_id: String,
    /// Target object type carrying external events or commands.
    pub object_type: String,
    /// Lifecycle transition id lacking `acceptReceipt`.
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

/// Diagnostic classification for separation-of-duties findings.
///
/// All three classes remain strictly fail-closed at admission until proof is
/// available, while separating missing policy intent, conservative unknowns,
/// and demonstrated self-approval or bypass witnesses.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum SodClassification {
    /// No typed independence, prior-approval, or emergency-stop policy covers
    /// this sensitive transition path.
    UnspecifiedPolicy,
    /// Conservative refusal: static analysis could not prove every required
    /// independence, binding, or immutability invariant on all paths.
    UnprovenPath,
    /// Demonstrated violation: a concrete self-approval, bypass, term-mutation,
    /// cross-object substitution, reopened-cycle, or non-restrictive stop
    /// witness refutes separation of duties.
    DemonstratedViolation,
}

impl SodClassification {
    /// Canonical `snake_case` wire label.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::UnspecifiedPolicy => "unspecified_policy",
            Self::UnprovenPath => "unproven_path",
            Self::DemonstratedViolation => "demonstrated_violation",
        }
    }
}

/// A possible path from a role's transition to a sensitive state.
/// This is structural reachability, not an execution from an initial state.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub struct SelfRatifiableFinding {
    /// Role able to both create the object and fire the ratifying transition.
    pub role: String,
    /// Transition action id lacking `independentOf` or `SoD` resource guard.
    pub action_id: String,
    /// Target object type with a `protected` creator field.
    pub object_type: String,
    /// Transition id that can reach a sensitive state.
    pub transition_id: String,
    /// Lifecycle property checked for this transition.
    pub lifecycle: String,
    /// An initial-state route to a source of this transition using only
    /// edges without a recognized gate. Absence does not prove independence.
    pub unguarded_prefix: Option<Vec<String>>,
    /// A shortest unguarded state path, starting at the transition target.
    pub state_path: Vec<String>,
    /// Why the last state is sensitive.
    pub sensitivity: &'static str,
    /// Diagnostic classification distinguishing unspecified policy, unproven
    /// conservative reachability, and demonstrated violations.
    pub classification: SodClassification,
    /// Actionable explanation of why this path was refused.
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

/// Stored property written directly from caller input with zero enforced law,
/// invariant, precondition, or derivation constraint.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub struct UnconstrainedWriteFinding {
    /// Upsert action accepting the unconstrained property.
    pub action_id: String,
    /// Target object type owning the property.
    pub object_type: String,
    /// Stored property id written directly from caller input.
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

/// Governed or sensitive entity type lacking an explicit `norn.read` policy rule.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub struct MissingReadPolicyFinding {
    /// Entity type governed by write/action policy or carrying protected/marked fields.
    pub object_type: String,
    /// Why this entity requires an explicit `norn.read` policy.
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

/// Complete deterministic red-team & unconstrained-write report.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct RedTeamReport {
    /// Roles that appear scoped on some rules yet hold unscoped grants elsewhere.
    pub scope_confinement: Vec<ScopeConfinementFinding>,
    /// External `mode: "fact"` transitions callable without `acceptReceipt`.
    pub unauthenticated_settlements: Vec<UnauthenticatedSettlementFinding>,
    /// Sensitive transitions reachable by a creator role without `SoD`.
    pub self_ratifiable_transitions: Vec<SelfRatifiableFinding>,
    /// Caller-written stored properties lacking any enforced law, invariant, precondition, or derive.
    pub unconstrained_writes: Vec<UnconstrainedWriteFinding>,
    /// Worst-case blast radius per role/principal if compromised or rogue (`norn-datalog`).
    pub rogue_blast_radius: Vec<RoguePrincipalBlastRadius>,
    /// Write-governed or protected/marked entity types lacking explicit `norn.read` rules.
    pub missing_read_policies: Vec<MissingReadPolicyFinding>,
    /// Mutations of governed or stateful entity types without declared access coverage.
    pub missing_write_policies: Vec<MissingWritePolicyFinding>,
    /// Read grants missing restrictions shared by the role's write grants.
    pub read_scope_broader_than_write: Vec<ReadScopeBroaderThanWriteFinding>,
    /// Datalog evaluation refusals (e.g. budget exhaustion or non-NFC constants).
    pub evaluation_errors: Vec<String>,
    /// Artifact envelopes that failed decoding during extraction.
    pub decode_errors: Vec<String>,
}

impl RedTeamReport {
    /// Returns `true` only when every Datalog program evaluated cleanly and no
    /// artifact failed decoding.
    #[must_use]
    pub fn is_complete(&self) -> bool {
        self.evaluation_errors.is_empty() && self.decode_errors.is_empty()
    }

    /// Canonical `camelCase` JSON representation for CLI/WASM projections.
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
        map.insert(
            "rogueBlastRadius".to_owned(),
            JsonValue::Array(
                self.rogue_blast_radius
                    .iter()
                    .map(RoguePrincipalBlastRadius::to_json_value)
                    .collect(),
            ),
        );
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
    /// Source mappings can create or revise facts independently of action stamps.
    /// An unresolved writer leaves the entire set of trusted targets unknown.
    observed_types: Option<BTreeSet<String>>,
    pub(crate) policies: Vec<AccessIr>,
    pub(crate) policy_artifacts: BTreeMap<String, String>,
    pub(crate) laws: Vec<(String, LawIR)>,
    pub(crate) decode_errors: Vec<String>,
}

pub(crate) fn extract_set(artifacts: &[ArtifactEnvelope]) -> ExtractedSet {
    let mut entity_names = BTreeMap::<&str, BTreeSet<String>>::new();
    let mut object_types = BTreeMap::new();
    let mut entity_v2_extensions = BTreeMap::new();
    let mut interfaces = BTreeMap::new();
    let mut actions = Vec::new();
    let mut policies = Vec::new();
    let mut policy_artifacts = BTreeMap::new();
    let mut laws = Vec::new();
    let mut decode_errors = Vec::new();
    for artifact in artifacts {
        match &artifact.payload {
            ArtifactPayload::Entity(entity) if entity.is_entity_ir_v2() => {
                match entity.to_json_value().decode::<EntityRoot>() {
                    Ok(EntityRoot::V2(root)) => {
                        let ty = root.object_type;
                        let name = ty.name.as_str().to_owned();
                        if let Some(v2_ext) =
                            root.extensions.as_ref().and_then(|ext| ext.get(V2_EXT_KEY))
                        {
                            entity_v2_extensions.insert(name.clone(), v2_ext.clone());
                        }
                        entity_names
                            .entry(artifact.artifact_id.as_str())
                            .or_default()
                            .insert(name.clone());
                        object_types.insert(name, ty);
                    }
                    Ok(EntityRoot::V2Interface(iface)) => {
                        interfaces
                            .insert(iface.interface.name.as_str().to_owned(), iface.interface);
                    }
                    Ok(
                        EntityRoot::V2Extension(_)
                        | EntityRoot::V2PropertyTypes(_)
                        | EntityRoot::V2Markings(_)
                        | EntityRoot::V1(_),
                    ) => {}
                    Err(err) => decode_errors.push(format!("{}: {err}", artifact.artifact_id)),
                }
            }
            ArtifactPayload::Action(action) => {
                match action.to_json_value().decode::<ActionRoot>() {
                    Ok(root) => actions.push(root),
                    Err(err) => decode_errors.push(format!("{}: {err}", artifact.artifact_id)),
                }
            }
            ArtifactPayload::Policy(policy) => {
                match policy.to_json_value().decode::<PolicyRoot>() {
                    Ok(PolicyRoot::Access(access)) => {
                        policy_artifacts
                            .insert(artifact.artifact_id.clone(), access.policy_id.clone());
                        policies.push(access);
                    }
                    Ok(PolicyRoot::Obligations(_) | PolicyRoot::Approval(_)) => {}
                    Err(err) => decode_errors.push(format!("{}: {err}", artifact.artifact_id)),
                }
            }
            ArtifactPayload::Law(law_payload) => {
                match law_payload.to_json_value().decode::<LawIR>() {
                    Ok(law) => laws.push((artifact.artifact_id.clone(), law)),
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
            | ArtifactPayload::DefinedConcept(_)
            | ArtifactPayload::Labels(_)
            | ArtifactPayload::Model(_) => {}
        }
    }
    decode_errors.sort();
    ExtractedSet {
        observed_types: observation_targets(artifacts, &entity_names),
        object_types,
        entity_v2_extensions,
        interfaces,
        actions,
        policies,
        policy_artifacts,
        laws,
        decode_errors,
    }
}

/// Resolve mapping targets by artifact ID after collecting all entity names.
/// Include all versions since observations can address the same fact key.
fn observation_targets(
    artifacts: &[ArtifactEnvelope],
    entity_names: &BTreeMap<&str, BTreeSet<String>>,
) -> Option<BTreeSet<String>> {
    use norn_ir::mapping::MappingDocument;

    let mut targets = BTreeSet::new();
    for artifact in artifacts {
        let ArtifactPayload::Mapping(payload) = &artifact.payload else {
            continue;
        };
        let MappingDocument::SourceRecord(mapping) =
            payload.to_json_value().decode::<MappingDocument>().ok()?
        else {
            continue;
        };
        if !mapping.entitlements.is_empty() {
            targets.insert("core.Entitlement".to_owned());
        }
        for map in mapping.maps {
            targets.extend(
                entity_names
                    .get(map.target.entity.as_str())?
                    .iter()
                    .cloned(),
            );
        }
    }
    Some(targets)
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
            | "subjectid"
            | "actor_id"
            | "actorid"
            | "user_id"
            | "userid"
            | "principal_id"
            | "principalid"
    )
}

/// Executes the advisory red-team checks over an artifact set.
#[must_use]
pub fn analyze_red_team(artifacts: &[ArtifactEnvelope]) -> RedTeamReport {
    let set = extract_set(artifacts);
    let mut evaluation_errors = Vec::new();
    let scope_confinement = scope::run_scope_confinement(&set, &mut evaluation_errors);
    let unauthenticated_settlements =
        settlement::run_external_settlement_check(&set, &mut evaluation_errors);
    let self_ratifiable_transitions = sod::run_sod_reachability(&set, &mut evaluation_errors);
    let unconstrained_writes = writes::collect_unconstrained_writes(&set);
    let rogue_blast_radius = governance::run_rogue_blast_radius(&set, &mut evaluation_errors);
    let missing_read_policies = reads::collect_missing_read_policies(&set);
    let missing_write_policies = write_policies::collect_missing_write_policies(&set);
    let read_scope_broader_than_write = read_scope::collect_read_scope_broader_than_write(&set);
    RedTeamReport {
        scope_confinement,
        unauthenticated_settlements,
        self_ratifiable_transitions,
        unconstrained_writes,
        rogue_blast_radius,
        missing_read_policies,
        missing_write_policies,
        read_scope_broader_than_write,
        evaluation_errors,
        decode_errors: set.decode_errors,
    }
}
