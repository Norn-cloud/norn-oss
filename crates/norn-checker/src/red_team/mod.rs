//! Terminating `norn-datalog` red-team analysis + unconstrained-write report (`RED-TEAM-1`).

macro_rules! finding_struct {
    ($(#[$meta:meta])* pub struct $name:ident { $($field:ident : $ty:ty => $key:literal),* $(,)? }) => {
        $(#[$meta])*
        #[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
        pub struct $name { $(pub $field: $ty,)* }
        impl $name {
            pub(super) fn to_json_value(&self) -> serde_json::Value {
                serde_json::json!({ $($key: self.$field,)* })
            }
        }
    };
}

mod access;
mod admission;
pub mod governance;
mod settlement;
mod sod;
mod writes;

pub use access::{MissingWritePolicyFinding, ReadScopeBroaderThanWriteFinding};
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

use std::collections::{BTreeMap, BTreeSet};

use norn_datalog::{
    Atom, Budget, Evaluation, ExecBudget, Facts, Literal, Mode, Predicate, Program, RelationKind,
    Rule, Term, Value, evaluate,
};
use norn_ir::access::{AccessCondition, AccessRule};
use norn_ir::{
    AccessIr, ActionRoot, ArtifactEnvelope, ArtifactPayload, EntityRoot, InterfaceDef, LawIR,
    Lifecycle, LifecycleOutcome, ObjectTypeDef, PolicyRoot, Property,
};
use serde_json::{Value as JsonValue, json};

finding_struct!(
    /// Role granted access to an entity/action without its declared scope attribute.
    pub struct ScopeConfinementFinding {
        rule_id: String => "ruleId",
        role: String => "role",
        action_id: String => "actionId",
        resource_type: String => "resourceType",
        missing_attribute: String => "missingAttribute",
    }
);
finding_struct!(
    /// External `mode: "fact"` transition callable without `acceptReceipt`.
    pub struct UnauthenticatedSettlementFinding {
        action_id: String => "actionId",
        object_type: String => "objectType",
        transition_id: String => "transitionId",
    }
);
finding_struct!(
    /// Transition reaching a completed/immutable state where one role can self-ratify.
    pub struct SelfRatifiableFinding {
        role: String => "role",
        action_id: String => "actionId",
        object_type: String => "objectType",
        transition_id: String => "transitionId",
    }
);
finding_struct!(
    /// Stored property written directly from caller input with zero enforced law,
    /// invariant, precondition, or derivation constraint.
    pub struct UnconstrainedWriteFinding {
        action_id: String => "actionId",
        object_type: String => "objectType",
        property: String => "property",
    }
);
finding_struct!(
    /// Governed or sensitive entity type lacking an explicit `norn.read` policy rule.
    pub struct MissingReadPolicyFinding {
        object_type: String => "objectType",
        reasons: Vec<String> => "reasons",
    }
);

/// Complete deterministic red-team & unconstrained-write report.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct RedTeamReport {
    pub scope_confinement: Vec<ScopeConfinementFinding>,
    pub unauthenticated_settlements: Vec<UnauthenticatedSettlementFinding>,
    pub self_ratifiable_transitions: Vec<SelfRatifiableFinding>,
    pub unconstrained_writes: Vec<UnconstrainedWriteFinding>,
    pub rogue_blast_radius: Vec<RoguePrincipalBlastRadius>,
    pub missing_read_policies: Vec<MissingReadPolicyFinding>,
    pub missing_write_policies: Vec<MissingWritePolicyFinding>,
    pub read_scope_broader_than_write: Vec<ReadScopeBroaderThanWriteFinding>,
    pub evaluation_errors: Vec<String>,
    pub decode_errors: Vec<String>,
}

pub(super) fn json_list<T>(items: &[T], f: impl Fn(&T) -> JsonValue) -> JsonValue {
    JsonValue::Array(items.iter().map(f).collect())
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
        let mut out = json!({
            "scopeConfinement": json_list(&self.scope_confinement, ScopeConfinementFinding::to_json_value),
            "unauthenticatedSettlements": json_list(&self.unauthenticated_settlements, UnauthenticatedSettlementFinding::to_json_value),
            "selfRatifiableTransitions": json_list(&self.self_ratifiable_transitions, SelfRatifiableFinding::to_json_value),
            "unconstrainedWrites": json_list(&self.unconstrained_writes, UnconstrainedWriteFinding::to_json_value),
            "rogueBlastRadius": json_list(&self.rogue_blast_radius, RoguePrincipalBlastRadius::to_json_value),
            "missingReadPolicies": json_list(&self.missing_read_policies, MissingReadPolicyFinding::to_json_value),
            "missingWritePolicies": json_list(&self.missing_write_policies, MissingWritePolicyFinding::to_json_value),
            "readScopeBroaderThanWrite": json_list(&self.read_scope_broader_than_write, ReadScopeBroaderThanWriteFinding::to_json_value),
        });
        if let Some(map) = out.as_object_mut() {
            if !self.evaluation_errors.is_empty() {
                map.insert("evaluationErrors".to_owned(), json!(self.evaluation_errors));
            }
            if !self.decode_errors.is_empty() {
                map.insert("decodeErrors".to_owned(), json!(self.decode_errors));
            }
        }
        out
    }
}

fn parse_atom(spec: &str) -> Atom {
    let spec = spec.trim();
    let (name, rest) = spec.split_once('(').unwrap_or((spec, ""));
    let terms = rest
        .strip_suffix(')')
        .unwrap_or(rest)
        .split(',')
        .map(str::trim)
        .filter(|v| !v.is_empty())
        .map(|v| Term::Variable(v.to_owned()))
        .collect();
    Atom {
        predicate: name.trim().to_owned(),
        terms,
    }
}

pub(super) fn program_spec(inputs: &str, derived: &str, rules_text: &str) -> Program {
    let predicates = [
        (inputs, RelationKind::Input),
        (derived, RelationKind::Derived),
    ]
    .into_iter()
    .flat_map(|(spec, kind)| {
        spec.split_whitespace().filter_map(move |e| {
            let (name, arity) = e.split_once('/')?;
            Some(Predicate {
                name: name.to_owned(),
                arity: arity.parse().ok()?,
                kind,
            })
        })
    })
    .collect();
    let rules = rules_text
        .lines()
        .map(str::trim)
        .filter(|l| !l.is_empty())
        .filter_map(|line| {
            let (id, clause) = line.split_once(':')?;
            let (head, body) = clause.split_once(":-").unwrap_or((clause, ""));
            let head = head.trim();
            let (mode, head) = head
                .strip_prefix('?')
                .map_or((Mode::Entailment, head), |r| (Mode::Validation, r));
            let body = body
                .split("),")
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(|lit| match lit.strip_prefix('!') {
                    Some(rest) => Literal::Negative(parse_atom(rest)),
                    None => Literal::Positive(parse_atom(lit)),
                })
                .collect();
            Some(Rule {
                id: id.trim().to_owned(),
                mode,
                head: parse_atom(head),
                body,
            })
        })
        .collect();
    Program {
        version: norn_datalog::Version::V1,
        predicates,
        rules,
    }
}

pub(super) fn push_strs(facts: &mut Facts, pred_name: &str, vals: &[&str]) {
    facts
        .entry(pred_name.to_owned())
        .or_default()
        .push(vals.iter().map(|v| Value::Text((*v).to_owned())).collect());
}

pub(super) fn as_str(val: &Value) -> &str {
    match val {
        Value::Text(text) => text.as_str(),
        Value::Bool(_) | Value::Scope(_) => "",
    }
}

pub(super) fn eval_program(
    label: &str,
    program: &Program,
    facts: &Facts,
    errors: &mut Vec<String>,
) -> Option<Evaluation> {
    evaluate(program, facts, Budget::default(), ExecBudget::default())
        .map_err(|err| errors.push(format!("{label}: {err:?}")))
        .ok()
}

pub(super) fn collect_tuples<T: Ord>(
    eval: &Evaluation,
    pred_name: &str,
    f: impl Fn(&[Value]) -> Option<T>,
) -> Vec<T> {
    eval.tuples(pred_name)
        .iter()
        .filter_map(|row| f(row.as_slice()))
        .collect::<BTreeSet<_>>()
        .into_iter()
        .collect()
}

pub(super) const V2_EXT_KEY: &str = "norn.v2/1.0.0";

pub(crate) struct ExtractedSet {
    pub(crate) object_types: BTreeMap<String, ObjectTypeDef>,
    pub(crate) entity_v2_extensions: BTreeMap<String, norn_ir::JsonValue>,
    pub(crate) interfaces: BTreeMap<String, InterfaceDef>,
    pub(crate) actions: Vec<ActionRoot>,
    observed_types: Option<BTreeSet<String>>,
    pub(crate) policies: Vec<AccessIr>,
    pub(crate) policy_artifacts: BTreeMap<String, String>,
    pub(crate) laws: Vec<(String, LawIR)>,
    pub(crate) decode_errors: Vec<String>,
}

fn decode_or_err<T, E: std::fmt::Display>(
    aid: &str,
    res: Result<T, E>,
    errors: &mut Vec<String>,
) -> Option<T> {
    res.map_err(|err| errors.push(format!("{aid}: {err}"))).ok()
}

pub(crate) fn extract_set(artifacts: &[ArtifactEnvelope]) -> ExtractedSet {
    extract_set_from(artifacts.iter())
}

pub(super) fn extract_set_from<'a>(
    artifacts: impl Iterator<Item = &'a ArtifactEnvelope> + Clone,
) -> ExtractedSet {
    let mut entity_names = BTreeMap::<&str, BTreeSet<String>>::new();
    let (mut object_types, mut entity_v2_extensions) = (BTreeMap::new(), BTreeMap::new());
    let (mut interfaces, mut policy_artifacts) = (BTreeMap::new(), BTreeMap::new());
    let (mut actions, mut policies, mut laws, mut decode_errors) =
        (Vec::new(), Vec::new(), Vec::new(), Vec::new());
    for artifact in artifacts.clone() {
        let aid = &artifact.artifact_id;
        if let ArtifactPayload::Entity(entity) = &artifact.payload {
            if !entity.is_entity_ir_v2() {
                continue;
            }
            match decode_or_err(
                aid,
                entity.to_json_value().decode::<EntityRoot>(),
                &mut decode_errors,
            ) {
                Some(EntityRoot::V2(root)) => {
                    let name = root.object_type.name.as_str().to_owned();
                    if let Some(ext) = root.extensions.as_ref().and_then(|e| e.get(V2_EXT_KEY)) {
                        entity_v2_extensions.insert(name.clone(), ext.clone());
                    }
                    entity_names
                        .entry(aid.as_str())
                        .or_default()
                        .insert(name.clone());
                    object_types.insert(name, root.object_type);
                }
                Some(EntityRoot::V2Interface(iface)) => {
                    interfaces.insert(iface.interface.name.as_str().to_owned(), iface.interface);
                }
                Some(
                    EntityRoot::V2Extension(_)
                    | EntityRoot::V2PropertyTypes(_)
                    | EntityRoot::V2Markings(_)
                    | EntityRoot::V1(_),
                )
                | None => {}
            }
        } else if let ArtifactPayload::Action(action) = &artifact.payload {
            if let Some(root) = decode_or_err(
                aid,
                action.to_json_value().decode::<ActionRoot>(),
                &mut decode_errors,
            ) {
                actions.push(root);
            }
        } else if let ArtifactPayload::Policy(policy) = &artifact.payload {
            if let Some(PolicyRoot::Access(access)) = decode_or_err(
                aid,
                policy.to_json_value().decode::<PolicyRoot>(),
                &mut decode_errors,
            ) {
                policy_artifacts.insert(aid.clone(), access.policy_id.clone());
                policies.push(access);
            }
        } else if let ArtifactPayload::Law(law_payload) = &artifact.payload
            && let Some(law) = decode_or_err(
                aid,
                law_payload.to_json_value().decode::<LawIR>(),
                &mut decode_errors,
            )
        {
            laws.push((aid.clone(), law));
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

fn observation_targets<'a>(
    artifacts: impl Iterator<Item = &'a ArtifactEnvelope>,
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
    v: &'a norn_ir::JsonValue,
    k: &str,
) -> Option<&'a norn_ir::JsonValue> {
    v.as_object()?.get(k)
}

pub(crate) fn v2_json_str<'a>(v: &'a norn_ir::JsonValue, k: &str) -> Option<&'a str> {
    v2_json_get(v, k)?.as_string()
}

pub(super) fn v2_str_any<'a>(v: &'a norn_ir::JsonValue, keys: &[&str]) -> Option<&'a str> {
    keys.iter().find_map(|k| v2_json_str(v, k))
}

pub(crate) fn v2_json_array<'a>(v: &'a norn_ir::JsonValue, k: &str) -> &'a [norn_ir::JsonValue] {
    v2_json_get(v, k)
        .and_then(norn_ir::JsonValue::as_array)
        .unwrap_or_default()
}

pub(super) fn v2_bindings(decl: &norn_ir::JsonValue) -> &[norn_ir::JsonValue] {
    v2_json_get(decl, "contract").map_or_default(|c| v2_json_array(c, "bindings"))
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
    if from_decl.is_empty() {
        action_v2_ext(action).map_or_default(|ext| v2_json_array(ext, "commands"))
    } else {
        from_decl
    }
}

pub(super) fn action_v2_accepts_receipt(action: &ActionRoot) -> bool {
    [action_v2_decl(action), action_v2_ext(action)]
        .into_iter()
        .flatten()
        .any(|o| {
            v2_json_get(o, "acceptReceipt").is_some_and(|v| !matches!(v, norn_ir::JsonValue::Null))
        })
}

pub(super) fn v2_written_enum_state(rule: &norn_ir::JsonValue) -> Option<&str> {
    let body = v2_json_get(v2_json_get(rule, "program")?, "body")?;
    let res = json_usize(v2_json_get(body, "result")?)?;
    let op = v2_json_get(
        v2_json_array(body, "lets")
            .iter()
            .find(|e| v2_json_get(e, "id").and_then(json_usize) == Some(res))?,
        "op",
    )?;
    (v2_json_str(op, "kind") == Some("const"))
        .then(|| v2_json_get(op, "value"))
        .flatten()
        .filter(|v| v2_json_str(v, "kind") == Some("enum"))
        .and_then(|v| v2_json_str(v, "value"))
}

pub(super) fn action_local_name(action: &ActionRoot) -> &str {
    action
        .action_id
        .rsplit_once('.')
        .map_or(action.action_id.as_str(), |(_, local)| local)
}

pub(super) fn matching_transitions<'a>(
    lc: &'a Lifecycle,
    target_state: Option<&str>,
    action_local: &str,
) -> Vec<&'a str> {
    let mut fallback = Vec::new();
    for tr in &lc.transitions {
        if target_state.is_none_or(|state| tr.to == state) {
            if tr.id.as_str() == action_local {
                return vec![tr.id.as_str()];
            }
            fallback.push(tr.id.as_str());
        }
    }
    fallback
}

pub(crate) fn v2_action_transitions(
    set: &ExtractedSet,
    action: &ActionRoot,
) -> Vec<(String, String, String)> {
    collect_v2_action_transitions(action, |ot, prop| {
        set.object_types.get(ot).and_then(|ty| {
            effective_object_lifecycles(set, ty)
                .into_iter()
                .find(|lc| lc.property.as_str() == prop)
        })
    })
}

fn collect_v2_action_transitions<'a>(
    action: &ActionRoot,
    lookup_lc: impl Fn(&str, &str) -> Option<&'a Lifecycle>,
) -> Vec<(String, String, String)> {
    let (mut out, local) = (BTreeSet::new(), action_local_name(action));
    if let Some(decl) = action_v2_decl(action) {
        let produced: BTreeSet<&str> = v2_bindings(decl)
            .iter()
            .filter(|b| v2_json_str(b, "mode") == Some("produce"))
            .filter_map(|b| v2_json_str(b, "name"))
            .collect();
        for w in v2_json_array(decl, "writes") {
            if v2_json_str(w, "binding").is_some_and(|b| BTreeSet::contains(&produced, b)) {
                continue;
            }
            if let (Some(ot), Some(prop)) =
                (v2_json_str(w, "objectType"), v2_json_str(w, "property"))
                && let Some(lc) = lookup_lc(ot, prop)
            {
                let target = v2_json_get(w, "rule").and_then(v2_written_enum_state);
                for tr_id in matching_transitions(lc, target, local) {
                    out.insert((ot.to_owned(), prop.to_owned(), tr_id.to_owned()));
                }
            }
        }
    }
    for container in [action_v2_decl(action), action_v2_ext(action)]
        .into_iter()
        .flatten()
    {
        for tr in v2_json_array(container, "stateTransitions") {
            let Some(ot) = v2_str_any(tr, &["objectType", "objectKind"]) else {
                continue;
            };
            let prop = v2_str_any(tr, &["lifecycle", "property"]).unwrap_or("status");
            if let Some(id) = v2_str_any(tr, &["transition", "transitionId", "id"]) {
                out.insert((ot.to_owned(), prop.to_owned(), id.to_owned()));
            } else if let Some(to) = v2_json_str(tr, "to")
                && let Some(lc) = lookup_lc(ot, prop)
            {
                for lc_tr in &lc.transitions {
                    if lc_tr.to == to {
                        out.insert((ot.to_owned(), prop.to_owned(), lc_tr.id.as_str().to_owned()));
                    }
                }
            }
        }
    }
    out.into_iter().collect()
}

fn ancestor_chain<'a>(set: &'a ExtractedSet, ty: &'a ObjectTypeDef) -> Vec<&'a ObjectTypeDef> {
    let (mut visited, mut out, mut current) = (BTreeSet::new(), Vec::new(), Some(ty));
    while let Some(def) = current {
        if !visited.insert(def.name.as_str()) {
            break;
        }
        out.push(def);
        let parent = def
            .extends
            .as_ref()
            .map(norn_ir::ObjectTypeName::as_str)
            .or_else(|| {
                set.entity_v2_extensions
                    .get(def.name.as_str())
                    .and_then(|e| v2_json_get(e, "object"))
                    .and_then(|o| v2_json_str(o, "extends"))
            });
        current = parent.and_then(|name| set.object_types.get(name));
    }
    out
}

pub(crate) fn effective_object_properties<'a>(
    set: &'a ExtractedSet,
    ty: &'a ObjectTypeDef,
) -> Vec<&'a Property> {
    let mut seen = BTreeSet::new();
    ancestor_chain(set, ty)
        .into_iter()
        .flat_map(|def| &def.properties)
        .filter(|p| seen.insert(p.id.as_str()))
        .collect()
}

pub(crate) fn effective_object_lifecycles<'a>(
    set: &'a ExtractedSet,
    ty: &'a ObjectTypeDef,
) -> Vec<&'a Lifecycle> {
    let mut seen = BTreeSet::new();
    ancestor_chain(set, ty)
        .into_iter()
        .flat_map(|def| &def.lifecycles)
        .filter(|lc| seen.insert(lc.property.as_str()))
        .collect()
}

pub(crate) fn type_governed_subjects(set: &ExtractedSet, ty: &ObjectTypeDef) -> BTreeSet<String> {
    governed_subject_refs(set, &ancestor_chain(set, ty))
        .into_iter()
        .map(str::to_owned)
        .collect()
}

fn governed_subject_refs<'a>(
    set: &'a ExtractedSet,
    ancestors: &[&'a ObjectTypeDef],
) -> BTreeSet<&'a str> {
    let mut subjects = BTreeSet::new();
    for def in ancestors {
        subjects.insert(def.name.as_str());
        for iface_name in &def.implements {
            subjects.insert(iface_name.as_str());
            if let Some(iface) = set.interfaces.get(iface_name.as_str()) {
                subjects.extend(
                    iface
                        .contract_owners(|name| set.interfaces.get(name.as_str()))
                        .into_iter()
                        .map(|o| o.name.as_str()),
                );
            }
        }
    }
    subjects
}

pub(super) fn sensitive_states<'a>(lc: &'a Lifecycle, has_v2_ext: bool) -> Vec<&'a str> {
    let mut states: Vec<&'a str> = lc.immutable.iter().map(String::as_str).collect();
    states.extend(
        lc.endings
            .iter()
            .filter(|e| matches!(e.outcome, LifecycleOutcome::Completed))
            .map(|e| e.state.as_str()),
    );
    if has_v2_ext {
        states.extend(lc.terminal.iter().map(String::as_str));
    }
    states
}

pub(super) fn collect_rule_roles(grant: &AccessRule) -> Vec<&str> {
    grant
        .all_of
        .iter()
        .filter_map(|cond| {
            if let AccessCondition::Role(role) = cond {
                Some(role.any_of.iter().map(String::as_str))
            } else {
                None
            }
        })
        .flatten()
        .collect()
}

pub(super) fn is_principal_identity_attr(name: &str) -> bool {
    matches!(
        name.to_ascii_lowercase().as_str(),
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

const FLAG_LC_EVENTS: u8 = 1;
const FLAG_MARKED: u8 = 2;

pub(super) struct TypeInfo<'a> {
    pub(super) ancestors: Vec<&'a ObjectTypeDef>,
    pub(super) prop_by_id: BTreeMap<&'a str, &'a Property>,
    pub(super) lc_by_prop: BTreeMap<&'a str, &'a Lifecycle>,
    pub(super) all_lifecycle_props: BTreeSet<&'a str>,
    pub(super) subjects: BTreeSet<&'a str>,
    pub(super) key_props: BTreeSet<&'a str>,
    pub(super) protected_props: BTreeSet<&'a str>,
    flags: u8,
}

impl<'a> TypeInfo<'a> {
    fn build(set: &'a ExtractedSet, ty: &'a ObjectTypeDef) -> Self {
        let ancestors = ancestor_chain(set, ty);
        let (mut prop_by_id, mut lc_by_prop) = (BTreeMap::new(), BTreeMap::new());
        let (mut key_props, mut protected_props, mut marked) =
            (BTreeSet::new(), BTreeSet::new(), false);
        for def in &ancestors {
            marked |= !def.markings.is_empty();
            for prop in &def.properties {
                if prop.protected {
                    protected_props.insert(prop.id.as_str());
                }
                if prop_by_id.insert(prop.id.as_str(), prop).is_none() {
                    marked |= !prop.markings.is_empty();
                }
            }
            for lc in &def.lifecycles {
                lc_by_prop.entry(lc.property.as_str()).or_insert(lc);
            }
            for id in &def.identity {
                key_props.extend(id.properties.iter().map(norn_ir::PropertyId::as_str));
            }
        }
        let subjects = governed_subject_refs(set, &ancestors);
        let mut all_lifecycle_props: BTreeSet<&'a str> = lc_by_prop.keys().copied().collect();
        for &subject in &subjects {
            if let Some(iface) = set.interfaces.get(subject) {
                marked |= !iface.markings.is_empty() || has_marked_iface_prop(&iface.properties);
                all_lifecycle_props.extend(iface.lifecycles.iter().map(|lc| lc.property.as_str()));
            }
        }
        let flags = if lc_by_prop.values().any(|lc| !lc.events.is_empty()) {
            FLAG_LC_EVENTS
        } else {
            0
        } | if marked { FLAG_MARKED } else { 0 };
        Self {
            ancestors,
            prop_by_id,
            lc_by_prop,
            all_lifecycle_props,
            subjects,
            key_props,
            protected_props,
            flags,
        }
    }

    pub(super) fn has_lc_events(&self) -> bool {
        self.flags & FLAG_LC_EVENTS != 0
    }

    pub(super) fn has_markings(&self) -> bool {
        self.flags & FLAG_MARKED != 0
    }

    pub(super) fn find_transition(
        &self,
        lc_prop: &str,
        tr_id: &str,
    ) -> Option<(&'a Lifecycle, &'a norn_ir::Transition)> {
        let lc = *self.lc_by_prop.get(lc_prop)?;
        lc.transitions
            .iter()
            .find(|tr| tr.id.as_str() == tr_id)
            .map(|tr| (lc, tr))
    }
}

pub(super) fn has_marked_property(properties: &[Property]) -> bool {
    properties.iter().any(|prop| !prop.markings.is_empty())
}

fn has_marked_iface_prop(properties: &[norn_ir::InterfaceProperty]) -> bool {
    properties.iter().any(|prop| !prop.markings.is_empty())
}

pub(super) struct RedTeamIndex<'a> {
    pub(super) set: &'a ExtractedSet,
    pub(super) types: BTreeMap<&'a str, TypeInfo<'a>>,
    pub(super) related_types: BTreeMap<&'a str, BTreeSet<&'a str>>,
    action_v2_transitions: Vec<Vec<(String, String, String)>>,
    pub(super) all_policy_roles: BTreeSet<&'a str>,
    pub(super) ambiguous_actions: BTreeSet<&'a str>,
}

impl<'a> RedTeamIndex<'a> {
    pub(super) fn build(set: &'a ExtractedSet) -> Self {
        let (mut types, mut related_types) =
            (BTreeMap::new(), BTreeMap::<&str, BTreeSet<&str>>::new());
        for (name, ty) in &set.object_types {
            let info = TypeInfo::build(set, ty);
            for def in &info.ancestors {
                related_types
                    .entry(name.as_str())
                    .or_default()
                    .insert(def.name.as_str());
                related_types
                    .entry(def.name.as_str())
                    .or_default()
                    .insert(name.as_str());
            }
            types.insert(name.as_str(), info);
        }
        let action_v2_transitions = set
            .actions
            .iter()
            .map(|action| {
                collect_v2_action_transitions(action, |ot, prop| {
                    types
                        .get(ot)
                        .and_then(|info| info.lc_by_prop.get(prop).copied())
                })
            })
            .collect();
        let all_policy_roles = set
            .policies
            .iter()
            .flat_map(|p| &p.rules)
            .flat_map(collect_rule_roles)
            .collect();
        let (mut seen_ids, mut ambiguous_actions) = (BTreeSet::new(), BTreeSet::new());
        for action in &set.actions {
            if !seen_ids.insert(action.action_id.as_str()) {
                ambiguous_actions.insert(action.action_id.as_str());
            }
        }
        Self {
            set,
            types,
            related_types,
            action_v2_transitions,
            all_policy_roles,
            ambiguous_actions,
        }
    }

    pub(super) fn v2_transitions(&self, idx: usize) -> &[(String, String, String)] {
        self.action_v2_transitions
            .get(idx)
            .map_or(&[], Vec::as_slice)
    }

    pub(super) fn effective_roles(&self, grant: &'a AccessRule) -> Vec<&'a str> {
        let roles = collect_rule_roles(grant);
        if roles.is_empty() {
            std::iter::once("*")
                .chain(self.all_policy_roles.iter().copied())
                .collect()
        } else {
            roles
        }
    }
}

/// Executes the advisory red-team checks over an artifact set.
#[must_use]
pub fn analyze_red_team(artifacts: &[ArtifactEnvelope]) -> RedTeamReport {
    analyze_red_team_set(extract_set(artifacts))
}

pub(super) fn analyze_red_team_set(set: ExtractedSet) -> RedTeamReport {
    let index = RedTeamIndex::build(&set);
    let mut evaluation_errors = Vec::new();
    let access_reports = access::collect_access_reports(&index);
    RedTeamReport {
        scope_confinement: access::run_scope_confinement(&index, &mut evaluation_errors),
        unauthenticated_settlements: settlement::run_external_settlement_check(
            &index,
            &mut evaluation_errors,
        ),
        self_ratifiable_transitions: sod::run_sod_reachability(&index, &mut evaluation_errors),
        unconstrained_writes: writes::collect_unconstrained_writes(&index),
        rogue_blast_radius: governance::run_rogue_blast_radius(&index, &mut evaluation_errors),
        missing_read_policies: access_reports.missing_read,
        missing_write_policies: access_reports.missing_write,
        read_scope_broader_than_write: access_reports.read_broader,
        evaluation_errors,
        decode_errors: set.decode_errors,
    }
}
