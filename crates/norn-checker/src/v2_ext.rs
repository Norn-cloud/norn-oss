mod action_report;
pub use action_report::{ACTION_REPORT_FORMAT, MAX_DEFINITION_REQUEST_BYTES, action_report};
mod action_timers;
mod agg_rev;
mod authority;
mod confidential_outcome;

pub(crate) const ACTION_KEYS: [&str; 23] = [
    "acceptReceipt",
    "access",
    "authority",
    "commands",
    "confidentialOutcome",
    "contract",
    "countBinding",
    "decisionBasis",
    "distinctFrom",
    "inputSchema",
    "linkWrites",
    "ownedRows",
    "preconditions",
    "refusals",
    "reverses",
    "review",
    "scope",
    "slice",
    "systemParams",
    "timers",
    "timezone",
    "transfers",
    "writes",
];
mod connector_binding;
pub(crate) mod count;
pub use count::validate_count_contract;
pub mod coverage;
pub mod created_links;
mod created_records;
mod endorsements;
pub use endorsements::{ActionEndorsement, action_endorsements};
mod flow_text;
mod fuel;
mod goal;
pub(crate) mod interface_links;
pub mod interfaces;
pub use fuel::rule_fuel_risks;
pub mod law_flow;
mod law_gaps;
pub use law_gaps::{DEFAULT_LAW_GAPS_LIMIT, LAW_GAPS_FORMAT, law_gaps, law_gaps_with_context};
pub mod link_fields;
pub mod list_laws;
pub mod made_links;
mod obligations;
mod presentation;
mod prose;
mod reversal_states;
pub mod standing_laws;
pub mod value_flows;
pub(crate) use obligations::laws;
mod view;
mod written_fields;

use flow_text::{blame, describe, release};

use std::cell::OnceCell;
use std::collections::{BTreeMap, BTreeSet};

use norn_core::{CoreEnv, ErrorCode};
use norn_ir::access::{
    AccessCondition, AccessRule, decode_policy_declassify_rules, decode_policy_reveal_rules,
};
use norn_ir::entity_v2::object::{ObjectTypeName, PropertyId};
use norn_ir::marking_wire::{EntityMarkings, Unreadable};
use norn_ir::v2::closure::{LawPolicy, UnknownPolicy};
use norn_ir::v2::core::{
    CoreProgram, Op, ReadPath, ReadSource, RulePayloadV3, TallyFilter, TallyMeasure,
};
use norn_ir::v2::idx::{Idx, ValueId};
use norn_ir::v2::label::{ImplicitRead, IntegrityLevel, LabelExpr, LabelSet, grants_endorse};
use norn_ir::v2::matching::{Exhaustiveness, HitPolicyV3};
use norn_ir::v2::ty::CoreType;
use norn_ir::{ArtifactEnvelope, DiagnosticSeverity, LinkId, MarkingId, SliceKey};
use serde_json::Value;

use crate::carried_markings::{CarriedMarkings, MarkingContracts};
use crate::entity_scopes::ScopedViews;
use crate::ifc::v2::admission::{ActionFlows, AdmissionRefusal, ProgramFacts};
use crate::ifc::v2::lattice::LabelCatalog;
use crate::ifc::v2::summary::{DeclassifyGuard, WriteTarget};
use crate::inherited_rules::{AddedRules, RuleContracts, UnreadRule};
use crate::judged_fields::JudgedFields;
use crate::{Diagnostic, DiagnosticCode, DiagnosticRemediation, RemediationHint, Span};

pub const EXTENSION_KEY: &str = "norn.v2/1.0.0";

pub mod codes {
    pub const CORE_ADMIT: &str = "v2.core.admit";
    pub const MATCH_NON_EXHAUSTIVE: &str = "v2.match.non_exhaustive";
    pub const MATCH_OVERLAP: &str = "v2.match.overlap";
    pub const DECISION_MARKED: &str = "v2.decision.marked";
    pub const DEFINITION_UNREADABLE: &str = "v2.definition.unreadable";
    pub const IFC_FLOW: &str = "v2.ifc.flow";
    pub const MARKING_UNKNOWN: &str = crate::markings::codes::UNKNOWN;
    pub const MARKED_PARTS: [&str; 4] = [
        DECISION_MARKED,
        DEFINITION_UNREADABLE,
        IFC_FLOW,
        MARKING_UNKNOWN,
    ];
    pub const LINK_NOT_SET: &str = "v2.action.link_not_set";
    pub const REVERSAL_REFUSED: &str = "v2.reversal.refused";
    pub const LAW_NOT_APPLIED: &str = "law.validation.not_applied";
    pub const INTERFACE_NOT_MET: [&str; 4] = [
        crate::interfaces::codes::DISJOINT_VIOLATION,
        crate::object_types::codes::INTERFACE_LINK_TARGET_MISMATCH,
        crate::object_types::codes::INTERFACE_LINK_WIDENS_CARDINALITY,
        crate::object_types::codes::MISSING_INTERFACE_LINK,
    ];
    pub const MC_CLAIM_FAULT: &str = "v2.mc.claim_fault";
    pub const MC_LAW_VIOLATION: &str = "v2.mc.law_violation";
    pub const MC_STRANDED_LINEAR: &str = "v2.mc.stranded_linear";
    pub const MC_DEADLOCK: &str = "v2.mc.deadlock";
    pub const PROSE_NO_EDITOR: &str = "v2.prose.no_editor";
}

pub(crate) enum Unfit {
    Invalid(String),
    Marked(String),
}

impl From<String> for Unfit {
    fn from(reason: String) -> Self {
        Self::Invalid(reason)
    }
}

impl From<&str> for Unfit {
    fn from(reason: &str) -> Self {
        Self::Invalid(reason.to_owned())
    }
}

type Grants = BTreeMap<String, BTreeSet<String>>;

type ProgramScope<'a> = (
    &'a BTreeMap<String, String>,
    &'a [ImplicitRead],
    &'a [(String, LabelSet)],
    Option<&'a LabelSet>,
);

pub(crate) const EXT: &str = "/extensions/norn.v2~11.0.0";
pub(crate) const SLOT: &str = "/payload/extensions/norn.v2~11.0.0";

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct V2Law {
    pub artifact_id: String,
    pub law_id: String,
    pub refusal: Option<String>,
}

#[must_use]
pub fn v2_laws(artifacts: &[ArtifactEnvelope]) -> Vec<V2Law> {
    let mut out = Vec::new();
    for (artifact, payload) in extensions(artifacts) {
        for (_, rule) in laws(&payload) {
            let law_id = at(&rule, "/ruleId").as_str().unwrap_or_default().to_owned();
            let refusal = match decode(&rule) {
                Ok(payload) => ProgramFacts::admit_rule(&payload, &env(&payload.slice))
                    .err()
                    .map(|refusal| refusal.to_string()),
                Err(error) => Some(error),
            };
            out.push(V2Law {
                artifact_id: artifact.artifact_id.clone(),
                law_id,
                refusal,
            });
        }
    }
    out
}

fn is_v2_candidate(artifact: &ArtifactEnvelope, payload: &Value) -> bool {
    payload.pointer(EXT).is_some()
        || (artifact.kind() == norn_ir::ArtifactKind::Entity
            && !array(at(payload, "/objectType/invariants")).is_empty())
}

fn unread_rules(
    rules: &RuleContracts,
    submitted: &[(&ArtifactEnvelope, Value)],
    base: &[ArtifactEnvelope],
) -> Vec<Diagnostic> {
    let named: Vec<(&str, ObjectTypeName)> = submitted
        .iter()
        .filter_map(|(artifact, payload)| {
            let object_type = at(payload, "/objectType/name").as_str()?;
            let name = ObjectTypeName(object_type.to_owned());
            Some((artifact.artifact_id.as_str(), name))
        })
        .collect();
    let own: BTreeSet<UnreadRule> = named
        .iter()
        .flat_map(|(_, name)| rules.unread_of(name))
        .collect();
    let in_base = |owner: &str| base.iter().any(|held| held.artifact_id == owner);
    let mut out = Vec::new();
    for (artifact, name) in named {
        let added = rules.added_to(&name);
        let repeated = added.repeated.into_iter();
        let repeated = repeated.filter(|held| in_base(&held.owner));
        let above = added.unread.into_iter().chain(repeated);
        let above = above.filter(|unread| unread.owner != artifact && !own.contains(unread));
        let mut site = Site {
            artifact,
            out: &mut out,
        };
        for unread in rules.unread_of(&name).into_iter().chain(above) {
            site.push(
                codes::CORE_ADMIT,
                "/payload/objectType",
                format!(
                    "{}: the rule at {} of {} could not be checked: {}",
                    name.as_str(),
                    unread.place,
                    unread.owner,
                    unread.reason
                ),
            );
        }
    }
    out
}

#[must_use]
pub fn check(artifacts: &[ArtifactEnvelope], base: &[ArtifactEnvelope]) -> Vec<Diagnostic> {
    let views = ScopedViews::new(artifacts, base, &BTreeSet::new());
    check_scoped(artifacts, base, &views)
}

pub(crate) fn check_scoped(
    artifacts: &[ArtifactEnvelope],
    base: &[ArtifactEnvelope],
    views: &ScopedViews<'_>,
) -> Vec<Diagnostic> {
    let has_connector = artifacts
        .iter()
        .any(|a| a.kind() == norn_ir::ArtifactKind::Connector);
    let candidate_payloads: Vec<(&ArtifactEnvelope, Value)> = artifacts
        .iter()
        .map(|artifact| (artifact, payload_json(artifact)))
        .collect();
    let has_v2 = candidate_payloads
        .iter()
        .any(|(artifact, payload)| is_v2_candidate(artifact, payload));
    if !has_v2 && !has_connector {
        return check_non_v2_candidates(&candidate_payloads, artifacts, base);
    }
    let mut declared: Vec<(&ArtifactEnvelope, Value)> =
        Vec::with_capacity(base.len().saturating_add(candidate_payloads.len()));
    for artifact in base {
        declared.push((artifact, payload_json(artifact)));
    }
    let candidate_start = declared.len();
    declared.extend(candidate_payloads);
    check_scoped_declared(base, &declared, candidate_start, has_connector, views)
}

pub(crate) fn check_all_scoped(
    artifacts: &[ArtifactEnvelope],
    base: &[ArtifactEnvelope],
    views: &ScopedViews<'_>,
) -> Vec<Diagnostic> {
    let has_connector = artifacts
        .iter()
        .any(|a| a.kind() == norn_ir::ArtifactKind::Connector);
    let candidate_payloads: Vec<(&ArtifactEnvelope, Value)> = artifacts
        .iter()
        .map(|artifact| (artifact, payload_json(artifact)))
        .collect();
    let has_v2 = candidate_payloads
        .iter()
        .any(|(artifact, payload)| is_v2_candidate(artifact, payload));
    if !has_v2 && !has_connector {
        let mut out = check_non_v2_candidates(&candidate_payloads, artifacts, base);
        out.extend(interfaces::check_with_candidates(&candidate_payloads, base));
        out.extend(link_fields::check_with_candidates(
            &candidate_payloads,
            base,
        ));
        out.extend(agg_rev::check_with_candidates(&candidate_payloads, base));
        return out;
    }
    let mut declared: Vec<(&ArtifactEnvelope, Value)> =
        Vec::with_capacity(base.len().saturating_add(candidate_payloads.len()));
    for artifact in base {
        declared.push((artifact, payload_json(artifact)));
    }
    let candidate_start = declared.len();
    declared.extend(candidate_payloads);
    let mut out = check_scoped_declared(base, &declared, candidate_start, has_connector, views);
    out.extend(interfaces::check_declared(&declared, candidate_start));
    out.extend(link_fields::check_declared(&declared, candidate_start));
    out.extend(agg_rev::check_declared(&declared, candidate_start));
    out
}

fn check_non_v2_candidates(
    candidate_payloads: &[(&ArtifactEnvelope, Value)],
    artifacts: &[ArtifactEnvelope],
    base: &[ArtifactEnvelope],
) -> Vec<Diagnostic> {
    let states = |(_, payload): &(&ArtifactEnvelope, Value)| {
        let mut above = ["/objectType/extends", "/objectType/implements"].into_iter();
        above.any(|part| payload.pointer(part).is_some())
    };
    if !candidate_payloads.iter().any(states) {
        return Vec::new();
    }
    let rules = RuleContracts::readable(base.iter().chain(artifacts));
    unread_rules(&rules, candidate_payloads, base)
}

fn check_scoped_declared(
    base: &[ArtifactEnvelope],
    declared: &[(&ArtifactEnvelope, Value)],
    candidate_start: usize,
    has_connector: bool,
    views: &ScopedViews<'_>,
) -> Vec<Diagnostic> {
    let world = World::from_declared(declared);
    let submitted = declared.get(candidate_start..).unwrap_or(&[]);
    let mut out = unread_rules(&world.rules, submitted, base);
    let mut named: BTreeSet<&str> = BTreeSet::new();
    let mut refusal_owners = BTreeMap::new();
    for (artifact, payload) in declared.iter().take(candidate_start) {
        for item in array(at(payload, "/extensions/norn.v2~11.0.0/refusals")) {
            if let Some(code) = item.get("code").and_then(Value::as_str) {
                refusal_owners.insert(
                    (crate::entity_scopes::scope_key(&artifact.scope), code),
                    item,
                );
            }
        }
    }
    for (artifact, payload) in submitted {
        if !is_v2_candidate(artifact, payload) {
            continue;
        }
        named.insert(artifact.artifact_id.as_str());
        let ext = at(payload, EXT);
        let mut site = Site {
            artifact: &artifact.artifact_id,
            out: &mut out,
        };
        world.unread_parts(&mut site);
        world.undeclared_markings(&mut site);
        presentation::check(&mut site, ext);
        if ext.pointer("/object/invariants").is_some() {
            site.push(
                codes::CORE_ADMIT,
                &format!("{SLOT}/object/invariants"),
                "declare classified invariants on objectType".to_owned(),
            );
        }
        for (suffix, msg) in law_flow::bad_timezones(ext) {
            site.push(codes::CORE_ADMIT, &format!("{SLOT}{suffix}"), msg);
        }
        check_refusals(&mut site, ext, artifact, &mut refusal_owners);
        if let Some(action) = ext.get("action") {
            world.action(&mut site, payload, action, None);
            written_fields::check(&world, &mut site, payload, &views.every());
        }
        for (index, view) in array(at(ext, "/views")).iter().enumerate() {
            world.view(
                &mut site,
                index,
                view,
                at(ext, "/object/name").as_str(),
                views.known(artifact).catalog(),
            );
        }
        for (pointer, rule) in laws(payload) {
            if let Some((payload, facts)) = site.admit_self_env(&pointer, &rule) {
                site.matches(&pointer, &payload.rule_id, &facts);
            }
        }
    }
    prose::check(declared, candidate_start, &world, &mut out);
    coverage::check(declared, &world, &mut out);
    goal::check(declared, &world, views, &mut out);
    if has_connector {
        let pool: Vec<&ArtifactEnvelope> = declared.iter().map(|(a, _)| *a).collect();
        let candidates: Vec<(&ArtifactEnvelope, Value)> = submitted
            .iter()
            .filter(|(a, p)| is_v2_candidate(a, p))
            .map(|(a, p)| (*a, p.clone()))
            .collect();
        out.extend(connector_binding::check(&candidates, &pool));
    }
    out.extend(crate::v2_mc::check(declared, &named));
    out
}

pub(crate) struct GovernedLaw {
    pub(crate) on_unknown_require_approval: bool,
    decoded: Option<DecodedGovernedLaw>,
}

struct DecodedGovernedLaw {
    payload: RulePayloadV3,
    trigger: String,
    slice_aliases: BTreeMap<String, String>,
    total: OnceCell<bool>,
}

impl GovernedLaw {
    pub(super) fn payload(&self) -> Option<&RulePayloadV3> {
        self.decoded.as_ref().map(|d| &d.payload)
    }

    fn from_value(rule: &Value) -> Self {
        let on_unknown_require_approval =
            at(rule, "/onUnknown").as_str() == Some("require_approval");
        let decoded = decode(rule).ok().map(|payload| DecodedGovernedLaw {
            payload,
            trigger: trigger(rule),
            slice_aliases: aliases(rule),
            total: OnceCell::new(),
        });
        Self {
            on_unknown_require_approval,
            decoded,
        }
    }

    fn added_to(object_type: &str, payload: RulePayloadV3) -> Self {
        let on_unknown_require_approval = matches!(
            payload.on_unknown,
            LawPolicy::Explicit(UnknownPolicy::RequireApproval)
        );
        let trigger = payload
            .slice
            .iter()
            .find(|entry| matches!(entry.key, SliceKey::TriggerObject))
            .map_or_else(String::new, |entry| entry.name.clone());
        let mut slice_aliases: BTreeMap<String, String> = payload
            .slice
            .iter()
            .map(|entry| (entry.name.clone(), entry.object_type.as_str().to_owned()))
            .collect();
        if let Some(on) = slice_aliases.get_mut(&trigger) {
            object_type.clone_into(on);
        }
        Self {
            on_unknown_require_approval,
            decoded: Some(DecodedGovernedLaw {
                payload,
                trigger,
                slice_aliases,
                total: OnceCell::new(),
            }),
        }
    }
}

impl DecodedGovernedLaw {
    fn is_total(&self) -> bool {
        *self.total.get_or_init(|| {
            ProgramFacts::admit_rule(&self.payload, &env(&self.payload.slice))
                .is_ok_and(|facts| facts.total())
        })
    }

    fn reads_written<'w>(
        &self,
        path: &ReadPath,
        binding: &str,
        writes: &'w law_flow::Writes,
    ) -> Option<&'w law_flow::Written> {
        let key = (binding.to_owned(), path.property.as_str().to_owned());
        writes
            .get(&key)
            .filter(|_| path.alias == self.trigger && path.hops.is_empty())
    }
}

struct GoverningLaw<'a> {
    binding: &'a str,
    object_type: &'a str,
    law: &'a DecodedGovernedLaw,
    decides: bool,
    presence: BTreeSet<ReadPath>,
}

struct World {
    catalog: LabelCatalog,
    every: LabelSet,
    objects: BTreeMap<String, Value>,
    carried: BTreeMap<String, CarriedMarkings>,
    contracts: MarkingContracts,
    unread: BTreeMap<String, Vec<Unreadable>>,
    undeclared: BTreeMap<String, Vec<(String, MarkingId)>>,
    actions: BTreeMap<String, Value>,
    governed: BTreeMap<String, Vec<GovernedLaw>>,
    linked_reads: Vec<LinkedRead>,
    added: BTreeMap<String, AddedRules>,
    rules: RuleContracts,
    types: law_flow::TypesByKind,
    judged: JudgedFields,
    forms: BTreeMap<String, BTreeMap<String, CoreType>>,
    compared: BTreeSet<String>,
    policies: BTreeMap<String, Grants>,
    declassifies: BTreeMap<String, Grants>,
}

struct Site<'a> {
    artifact: &'a str,
    out: &'a mut Vec<Diagnostic>,
}

struct Program<'a> {
    pointer: String,
    rule: &'a Value,
    sink: Sink,
}

enum Sink {
    Write {
        binding: String,
        object_type: String,
        property: String,
    },
    Refusal {
        code: String,
        member: String,
    },
}

struct Audit<'a> {
    ledger: Option<&'a str>,
    access: Option<&'a str>,
    scope: &'a [String],
    grants: &'a Grants,
}

impl Audit<'_> {
    fn guard<'r>(&'r self, rules: &'r BTreeMap<String, LabelSet>) -> DeclassifyGuard<'r> {
        DeclassifyGuard {
            ledger_category: self.ledger,
            access_policy: self.access,
            scope_required: self.scope,
            rules,
            endorse_granted: self.grants.keys().any(|marking| grants_endorse(marking)),
        }
    }
}

fn add_inherited<'a>(
    rules: &RuleContracts,
    objects: impl Iterator<Item = &'a String>,
    governed: &mut BTreeMap<String, Vec<GovernedLaw>>,
) -> BTreeMap<String, AddedRules> {
    let mut each = BTreeMap::new();
    for name in objects {
        let mut added = rules.added_to(&ObjectTypeName(name.clone()));
        let held = governed.entry(name.clone()).or_default();
        let laws = std::mem::take(&mut added.rules).into_iter();
        held.extend(laws.map(|rule| GovernedLaw::added_to(name, rule)));
        each.insert(name.clone(), added);
    }
    each
}

fn compared_types<'a>(
    declared: &[(&ArtifactEnvelope, Value)],
    contracts: &MarkingContracts,
    objects: impl Iterator<Item = &'a String>,
) -> BTreeSet<String> {
    let stated: BTreeSet<String> = declared
        .iter()
        .filter(|(_, payload)| {
            payload
                .pointer(EXT)
                .is_some_and(|ext| !array(at(ext, "/noOverlap")).is_empty())
        })
        .filter_map(|(_, payload)| law_flow::entity_object_shape(payload))
        .map(|(name, _)| name)
        .collect();
    objects
        .filter(|name| {
            contracts
                .kinds(name)
                .into_iter()
                .any(|kind| stated.contains(kind))
        })
        .cloned()
        .collect()
}

fn forms_of(object: &Value) -> impl Iterator<Item = (String, CoreType)> {
    let fields = at(object, "/properties").as_object().into_iter().flatten();
    fields.filter_map(|(id, field)| {
        let form = serde_json::from_value(field.get("type")?.clone()).ok()?;
        Some((id.clone(), form))
    })
}

type LinkedRead = (String, String, Option<BTreeSet<ObjectTypeName>>);

fn link_target_of(
    objects: &BTreeMap<String, Value>,
    rules: &RuleContracts,
    from: &ObjectTypeName,
    link: &LinkId,
) -> Option<ObjectTypeName> {
    let links = at(objects.get(from.as_str())?, "/links");
    let stated = at(member(links, link.as_str()), "/target").as_str();
    let target = stated.or_else(|| rules.link_target(from, link.as_str()))?;
    Some(ObjectTypeName(target.to_owned()))
}

fn linked_reads_of(
    governed: &BTreeMap<String, Vec<GovernedLaw>>,
    types: &law_flow::TypesByKind,
    target: law_flow::Target<'_>,
) -> Vec<LinkedRead> {
    let mut linked_reads = Vec::new();
    for (owner, laws) in governed {
        let owner = ObjectTypeName(owner.clone());
        for law in laws.iter().filter_map(|law| law.decoded.as_ref()) {
            let reads = law_flow::linked_reads(&law.payload.program, &owner, types, target);
            for (path, reached) in reads {
                linked_reads.push((
                    law.payload.rule_id.clone(),
                    path.property.as_str().to_owned(),
                    reached.and_then(|mut stages| stages.pop()),
                ));
            }
        }
    }
    linked_reads
}

struct DeclaredMarkings {
    entities: Vec<EntityMarkings>,
    unread: BTreeMap<String, Vec<norn_ir::marking_wire::Unreadable>>,
    undeclared: BTreeMap<String, Vec<(String, MarkingId)>>,
}

fn declared_markings_of(
    declared: &[(&ArtifactEnvelope, Value)],
    markings: &BTreeMap<MarkingId, norn_ir::MarkingIr>,
) -> DeclaredMarkings {
    let mut entities = Vec::new();
    let mut unread = BTreeMap::new();
    let mut undeclared = BTreeMap::new();
    for (artifact, payload) in declared {
        if artifact.kind() == norn_ir::ArtifactKind::Entity
            && let Ok(entity) = serde_json::from_value::<EntityMarkings>(payload.clone())
        {
            if let Some(form) = entity.object_form() {
                let named: Vec<(String, MarkingId)> = form
                    .stated_markings()
                    .into_iter()
                    .filter(|(_, marking)| !markings.contains_key(*marking))
                    .map(|(place, marking)| (place, marking.clone()))
                    .collect();
                if !named.is_empty() {
                    undeclared.insert(artifact.artifact_id.clone(), named);
                }
                if !form.unreadable.is_empty() {
                    unread.insert(artifact.artifact_id.clone(), form.unreadable);
                }
            }
            entities.push(entity);
        }
    }
    DeclaredMarkings {
        entities,
        unread,
        undeclared,
    }
}

impl World {
    fn new(pool: &[&ArtifactEnvelope]) -> Self {
        let declared: Vec<_> = pool.iter().map(|a| (*a, payload_json(a))).collect();
        Self::from_declared(&declared)
    }

    fn from_declared(declared: &[(&ArtifactEnvelope, Value)]) -> Self {
        let markings = crate::markings::marking_catalog(declared.iter().map(|(a, _)| *a));
        let mut objects = BTreeMap::new();
        let mut forms: BTreeMap<String, BTreeMap<String, CoreType>> = BTreeMap::new();
        let mut actions = BTreeMap::new();
        let mut governed: BTreeMap<String, Vec<GovernedLaw>> = BTreeMap::new();
        let mut policies = BTreeMap::new();
        let mut declassifies = BTreeMap::new();
        for (artifact, payload) in declared {
            if let Some(ext) = payload.pointer(EXT)
                && let Some(object) = ext.get("object")
                && let Some(name) = at(object, "/name").as_str()
            {
                objects.insert(name.to_owned(), object.clone());
                forms
                    .entry(name.to_owned())
                    .or_default()
                    .extend(forms_of(object));
                let rules: Vec<_> = laws(payload)
                    .into_iter()
                    .map(|(_, rule)| GovernedLaw::from_value(&rule))
                    .collect();
                governed.insert(name.to_owned(), rules);
            } else if let Some((name, object)) = law_flow::entity_object_shape(payload) {
                let rules: Vec<_> = laws(payload)
                    .into_iter()
                    .map(|(_, rule)| GovernedLaw::from_value(&rule))
                    .collect();
                objects.entry(name.clone()).or_insert(object);
                if !rules.is_empty() {
                    governed.entry(name).or_insert(rules);
                }
            }
            if let Some(ext) = payload.pointer(EXT)
                && let Some(action) = ext.get("action")
                && let Some(id) = at(action, "/contract/actionId").as_str()
            {
                actions.insert(id.to_owned(), action.clone());
            }
            if let Some(id) = at(payload, "/policyId").as_str() {
                if let Ok(rules) = decode_policy_reveal_rules(artifact) {
                    policies.insert(id.to_owned(), grants(&rules));
                }
                if let Ok(rules) = decode_policy_declassify_rules(artifact) {
                    declassifies.insert(id.to_owned(), grants(&rules));
                }
            }
        }
        let rules = RuleContracts::readable(declared.iter().map(|(artifact, _)| *artifact));
        let judged = JudgedFields::of_artifacts(declared.iter().map(|(artifact, _)| *artifact));
        let added = add_inherited(&rules, objects.keys(), &mut governed);
        let types = rules.types_by_kind();
        let linked_reads = linked_reads_of(&governed, &types, &|from, link| {
            link_target_of(&objects, &rules, from, link)
        });
        let catalog = LabelCatalog::new(markings.values());
        let every = catalog.label(markings.keys()).unwrap_or_default();
        let DeclaredMarkings {
            entities,
            unread,
            undeclared,
        } = declared_markings_of(declared, &markings);
        let contracts = MarkingContracts::of_payloads(entities);
        let carried = objects
            .keys()
            .map(|name| (name.clone(), contracts.carried_by(name)))
            .collect();
        Self {
            compared: compared_types(declared, &contracts, objects.keys()),
            catalog,
            every,
            objects,
            carried,
            contracts,
            unread,
            undeclared,
            actions,
            governed,
            linked_reads,
            added,
            types,
            rules,
            judged,
            forms,
            policies,
            declassifies,
        }
    }

    fn governing(
        &self,
        (payload, action): (&Value, &Value),
        writes: &law_flow::Writes,
    ) -> (Vec<ImplicitRead>, Vec<(String, LabelSet)>) {
        let created = created_records::covered(self, payload, action);
        let (mut out, mut laws) = (Vec::new(), BTreeMap::<String, LabelSet>::new());
        for (law, label) in self.compared_fields(action, writes) {
            if !self.catalog.flows_to(&label, &LabelSet::default()) {
                let entry = laws.entry(law).or_default();
                *entry = self.catalog.join(entry, &label);
            }
            out.push(ImplicitRead {
                guard: ValueId::from_raw(0),
                label: LabelExpr::Static { label },
            });
        }
        for governing in self.governing_laws(action, writes) {
            if !governing.decides {
                continue;
            }
            let GoverningLaw {
                binding,
                object_type,
                law,
                presence,
                ..
            } = governing;
            let mut read = LabelSet::default();
            law.payload.program.each_op(&mut |op| {
                if let Op::Read { path } | Op::Exists { path } = op
                    && !presence.contains(path)
                {
                    let label = law
                        .reads_written(path, binding, writes)
                        .map_or_else(
                            || self.law_read(&law.slice_aliases, path),
                            |write| {
                                let row = self.row(object_type).ok()?;
                                if created.contains(binding) && matches!(op, Op::Read { .. }) {
                                    return Some(write.label.clone());
                                }
                                Some(self.catalog.join(&row, &write.label))
                            },
                        )
                        .unwrap_or_else(|| self.every.clone());
                    read = self.catalog.join(&read, &label);
                    out.push(ImplicitRead {
                        guard: ValueId::from_raw(0),
                        label: LabelExpr::Static { label },
                    });
                }
            });
            if !self.catalog.flows_to(&read, &LabelSet::default()) {
                let entry = laws.entry(law.payload.rule_id.clone()).or_default();
                *entry = self.catalog.join(entry, &read);
            }
        }
        (out, laws.into_iter().collect())
    }

    fn compared_fields(
        &self,
        action: &Value,
        writes: &law_flow::Writes,
    ) -> Vec<(String, LabelSet)> {
        if self.linked_reads.is_empty() || writes.is_empty() {
            return Vec::new();
        }
        let bindings = array(at(action, "/contract/bindings"));
        let existing: BTreeMap<&str, &str> = bindings
            .iter()
            .filter(|binding| at(binding, "/mode").as_str() != Some("produce"))
            .filter_map(|binding| {
                let name = at(binding, "/name").as_str()?;
                Some((name, at(binding, "/objectType").as_str()?))
            })
            .collect();
        let changed: Vec<(&str, &str)> = writes
            .keys()
            .filter_map(|(binding, property)| {
                Some((*existing.get(binding.as_str())?, property.as_str()))
            })
            .collect();
        let mut found = Vec::new();
        if changed.is_empty() {
            return found;
        }
        for (rule_id, property, ends) in &self.linked_reads {
            for (object_type, _) in changed.iter().filter(|(object_type, name)| {
                let is_end = |end: &ObjectTypeName| end.as_str() == *object_type;
                *name == property.as_str()
                    && ends.as_ref().is_none_or(|ends| ends.iter().any(is_end))
            }) {
                let label = ends
                    .as_ref()
                    .and_then(|_| self.sink(object_type, property).ok())
                    .unwrap_or_else(|| self.every.clone());
                found.push((rule_id.clone(), label));
            }
        }
        found
    }

    fn governing_laws<'a>(
        &'a self,
        action: &'a Value,
        writes: &law_flow::Writes,
    ) -> Vec<GoverningLaw<'a>> {
        let shape = law_flow::Bindings::of_action(action, &self.objects, &self.rules);
        let mut governing = Vec::new();
        for (binding, object_type) in law_flow::written(action) {
            for law in self.governed.get(object_type).into_iter().flatten() {
                let Some(law) = law.decoded.as_ref() else {
                    continue;
                };
                let core = &law.payload.program;
                let governs = (law.trigger.as_str(), binding);
                let decides = !(law_flow::framed(core, governs, writes, &shape)
                    || law_flow::holds(core, governs, writes, &shape) && law.is_total());
                let presence = if decides && law.is_total() {
                    law_flow::only_presence(core, governs, writes, &shape)
                } else {
                    BTreeSet::new()
                };
                governing.push(GoverningLaw {
                    binding,
                    object_type,
                    law,
                    decides,
                    presence,
                });
            }
        }
        governing
    }

    fn writes(
        &self,
        action_programs: &[Program<'_>],
        admitted: &[AdmitCached],
        aliases: &BTreeMap<String, String>,
        audit: &Audit<'_>,
    ) -> law_flow::Writes {
        let mut out = law_flow::Writes::new();
        for (program, cached) in action_programs.iter().zip(admitted) {
            let Sink::Write {
                binding,
                object_type,
                property,
            } = &program.sink
            else {
                continue;
            };
            let Ok((payload, facts)) = cached else {
                out.insert(
                    (binding.clone(), property.clone()),
                    law_flow::Written {
                        label: self.every.clone(),
                        program: None,
                        output: None,
                    },
                );
                continue;
            };
            let core = facts.admitted().program();
            let schema = self.schema(core, aliases);
            let approved = approved(core, audit.grants);
            let target = WriteTarget {
                object_type: ObjectTypeName(object_type.clone()),
                property: PropertyId(property.clone()),
                value: core.body.result,
                sink: self.sink(object_type, property).unwrap_or_default(),
            };
            let flows = ActionFlows {
                preconditions: &[],
                identity: &[],
                writes: std::slice::from_ref(&target),
                governing: &[],
                declassify: audit.guard(&approved),
                schema: &schema,
            };
            let report = facts.summarize(&self.catalog, &flows);
            let label = report.summary.writes.first().map_or_else(
                || self.every.clone(),
                |site| self.floor(&site.label, &schema),
            );
            let program = Some(core.clone());
            let output = Some(payload.output.clone());
            out.entry((binding.clone(), property.clone()))
                .and_modify(|written| {
                    written.label = self.catalog.join(&written.label, &label);
                    written.program = None;
                    written.output = None;
                })
                .or_insert(law_flow::Written {
                    label,
                    program,
                    output,
                });
        }
        out
    }

    fn audit<'a>(
        &'a self,
        (action_id, payload, action): (&'a str, &Value, &'a Value),
        scope: &'a [String],
    ) -> Audit<'a> {
        let access = at(action, "/access").as_str();
        let ledgered = at(payload, "/ledgered").as_bool() == Some(true);
        Audit {
            ledger: ledgered.then_some(action_id),
            access,
            scope,
            grants: access
                .and_then(|id| self.declassifies.get(id))
                .unwrap_or(&NO_GRANTS),
        }
    }

    fn action(
        &self,
        site: &mut Site<'_>,
        payload: &Value,
        action: &Value,
        mut sites: Option<&mut Vec<ActionEndorsement>>,
    ) {
        let action_id = at(action, "/contract/actionId")
            .as_str()
            .unwrap_or_default();
        let scope: Vec<String> = strings(at(payload, "/scopeRequired"));
        let audit = self.audit((action_id, payload, action), &scope);
        if !valid_decision_capability(action) {
            site.push(
                codes::CORE_ADMIT,
                &format!("{SLOT}/action/decisionBasis"),
                format!("{action_id}: invalid decision capability"),
            );
        }
        created_links::check(self, site, action_id, action);
        if let Some(raw) = action.get("decisionBasis")
            && let Err(unfit) = self.decision_basis(action, raw)
        {
            let (code, reason) = match unfit {
                Unfit::Invalid(reason) => (codes::CORE_ADMIT, reason),
                Unfit::Marked(reason) => (codes::DECISION_MARKED, reason),
            };
            site.push(
                code,
                &format!("{SLOT}/action/decisionBasis"),
                format!("{action_id}: {reason}"),
            );
        }
        if let Err(reason) = authority::check(self, action) {
            site.push(
                codes::CORE_ADMIT,
                &format!("{SLOT}/action/authority"),
                format!("{action_id}: {reason}"),
            );
        }
        if let Some(raw) = action.get("review")
            && let Err(reason) = self.review(action, raw)
        {
            site.push(
                codes::CORE_ADMIT,
                &format!("{SLOT}/action/review"),
                format!("{action_id}: {reason}"),
            );
        }
        let aliases = aliases(action);
        let core_env = snapshot_env(aliases.keys().cloned());
        let outcome = confidential_outcome::resolve(self, site, action_id, action)
            .ok()
            .flatten();
        let action_programs = programs(action);
        let admitted: Vec<AdmitCached> = action_programs
            .iter()
            .map(|program| admit_rule_cached(program.rule, &core_env))
            .collect();
        let writes = self.writes(&action_programs, &admitted, &aliases, &audit);
        action_timers::check(self, site, action_id, action, &writes);
        let (governing, laws) = self.governing((payload, action), &writes);
        let mut state = confidential_outcome::ActionIfc::default();
        for (program, cached) in action_programs.iter().zip(admitted) {
            self.check_program(
                site,
                (action_id, &audit),
                (&aliases, &governing, &laws, outcome.as_ref()),
                program,
                cached,
                sites.as_deref_mut(),
                &mut state,
            );
        }
        if writes.is_empty() && !array(at(action, "/linkWrites")).is_empty() {
            confidential_outcome::add_link_deciders(self, &laws, &mut state);
        }
        if let Some(l_out) = &outcome {
            let decision = confidential_outcome::CommitDecision {
                action_id,
                ext: at(payload, EXT),
                action,
                aliases: &aliases,
                l_out,
                commit_floor: &state.commit_floor,
                deciders: state.deciders,
                untrusted_decider: state.untrusted_decider,
                laws: &laws,
            };
            confidential_outcome::check_action(self, site, decision);
        } else if !state.deciders.is_empty() {
            let decider = LabelExpr::Join {
                parts: state.deciders,
            };
            let clears = release(state.untrusted_decider);
            site.commits(action_id, &blame(&self.catalog, &decider, &laws), clears);
        }
    }

    #[allow(
        clippy::too_many_arguments,
        reason = "carries cached admission result alongside action IFC scope"
    )]
    fn check_program(
        &self,
        site: &mut Site<'_>,
        (action_id, audit): (&str, &Audit<'_>),
        (aliases, governing, laws, outcome): ProgramScope<'_>,
        program: &Program<'_>,
        cached: AdmitCached,
        sites: Option<&mut Vec<ActionEndorsement>>,
        state: &mut confidential_outcome::ActionIfc,
    ) {
        let (rule, facts) = match cached {
            Ok(pair) => pair,
            Err((code, message)) => {
                site.push(code, &program.pointer, message);
                return;
            }
        };
        site.matches(&program.pointer, &rule.rule_id, &facts);
        let core = facts.admitted().program();
        let schema = self.schema(core, aliases);
        let approved = approved(core, audit.grants);
        let result = core.body.result;
        let Some((object_type, property, sink)) = confidential_outcome::resolve_sink(
            self,
            site,
            &program.pointer,
            &rule.rule_id,
            &program.sink,
            outcome,
        ) else {
            return;
        };
        let target = WriteTarget {
            object_type: ObjectTypeName(object_type.clone()),
            property: PropertyId(property.clone()),
            value: result,
            sink,
        };
        let refusal = matches!(&program.sink, Sink::Refusal { member, .. } if member == "when");
        let preconditions = if refusal { vec![result] } else { Vec::new() };
        let flows = ActionFlows {
            preconditions: &preconditions,
            identity: &[],
            writes: std::slice::from_ref(&target),
            governing,
            declassify: audit.guard(&approved),
            schema: &schema,
        };
        let report = facts.summarize(&self.catalog, &flows);
        if let Some(out) = sites {
            endorsements::record(
                out,
                (site.artifact, action_id, audit.access.unwrap_or_default()),
                (&program.pointer, &rule.rule_id),
                (&object_type, &property),
                aliases,
                core,
                report.summary.endorse,
            );
        }
        let floor = self.floor(&report.summary.commit_pc, &schema);
        state.commit_floor = self.catalog.join(&state.commit_floor, &floor);
        if !self.catalog.flows_to(&floor, &LabelSet::default()) {
            state.untrusted_decider |= matches!(floor.integrity, IntegrityLevel::Untrusted);
            state.deciders.push(report.summary.commit_pc);
        }
        confidential_outcome::report_findings(
            self,
            site,
            (program, &rule.rule_id, &object_type, &property),
            (&schema, laws),
            report.findings,
        );
    }

    fn untrusted(&self, expr: &LabelExpr, schema: &BTreeMap<ReadPath, LabelSet>) -> bool {
        matches!(
            self.floor(expr, schema).integrity,
            IntegrityLevel::Untrusted
        )
    }

    fn floor(&self, expr: &LabelExpr, schema: &BTreeMap<ReadPath, LabelSet>) -> LabelSet {
        match expr {
            LabelExpr::Static { label } => label.clone(),
            LabelExpr::RowMarkings { path } => schema
                .get(path)
                .cloned()
                .unwrap_or_else(|| self.every.clone()),
            LabelExpr::LinkMarkings { .. } => LabelSet::default(),
            LabelExpr::Join { parts } => parts.iter().fold(LabelSet::default(), |acc, part| {
                self.catalog.join(&acc, &self.floor(part, schema))
            }),
            LabelExpr::Endorsed { label } => LabelCatalog::endorse(&self.floor(label, schema)),
        }
    }

    fn decision_basis(&self, action: &Value, raw: &Value) -> Result<(), Unfit> {
        use norn_ir::v2::decision::DecisionBasis;
        let basis = raw
            .as_str()
            .and_then(DecisionBasis::parse)
            .ok_or("unknown decision basis")?;
        if basis.is_count() {
            return count::check(self, action, basis);
        }
        for &name in norn_ir::v2::review::EXCLUDED_REVIEW_EFFECTS.iter().chain(&[
            "review",
            "stateTransitions",
            "quantityEffects",
        ]) {
            if action.get(name).is_some() {
                return Err(format!("decision basis excludes {name}").into());
            }
        }
        let [write] = array(at(action, "/writes")) else {
            return Err("decision requires exactly one status write".into());
        };
        let contract: norn_ir::v2::claims::ActionContractV2 =
            serde_json::from_value(at(action, "/contract").clone()).map_err(|e| e.to_string())?;
        let mut pins = contract.bindings.iter();
        let subject = pins.next().ok_or("missing decision subject")?;
        if contract
            .bindings
            .iter()
            .any(|b| b.mode != norn_ir::v2::claims::BindingMode::Pin)
            || at(write, "/binding").as_str() != Some(subject.name.as_str())
            || at(write, "/objectType").as_str() != Some(subject.object_type.as_str())
            || at(write, "/property").as_str() != Some("status")
        {
            return Err("decision must write only the primary pinned subject status".into());
        }
        if basis == DecisionBasis::RecordObservation {
            if pins.next().is_some()
                || at(write, "/rule/program/body/lets/0/op/value/value").as_str()
                    != Some("recorded")
                || array(at(write, "/rule/program/body/lets")).len() != 1
            {
                return Err("recording needs one subject and a constant recorded state".into());
            }
            if !observation_only(action) {
                return Err("recording can only inspect the subject status".into());
            }
            return Ok(());
        }
        let mandate = pins.next().ok_or("missing mandate pin")?;
        if pins.next().is_some()
            || mandate.object_type == subject.object_type
            || mandate.name != "mandate"
        {
            return Err("expected a distinct second pin named mandate".into());
        }
        let field = |ty: &str, name: &str| -> Result<(), String> {
            let obj = self.objects.get(ty).ok_or("unknown authority object")?;
            let prop = member(at(obj, "/properties"), name);
            let kind = at(prop, "/type/kind").as_str();
            let optional_branch = ty == mandate.object_type.as_str()
                && name == "branch_id"
                && kind == Some("option")
                && at(prop, "/type/inner/kind").as_str() == Some("text");
            if kind != Some("text") && !optional_branch {
                return Err(format!("authority needs unmarked text {ty}.{name}"));
            }
            Ok(())
        };
        let read = basis.deciding_fields(&contract, None);
        for (ty, name) in &read {
            field(ty.as_str(), name)?;
        }
        self.unmarked("authority", &read)
    }

    fn review(&self, action: &Value, raw: &Value) -> Result<(), String> {
        let mapping: norn_ir::v2::review::ReviewMapping =
            serde_json::from_value(raw.clone()).map_err(|e| e.to_string())?;
        let contract =
            serde_json::from_value(at(action, "/contract").clone()).map_err(|e| e.to_string())?;
        for &name in norn_ir::v2::review::EXCLUDED_REVIEW_EFFECTS {
            if action.get(name).is_some() {
                return Err(format!("review does not support {name}"));
            }
        }
        let inputs = action
            .get("inputSchema")
            .and_then(Value::as_object)
            .into_iter()
            .flat_map(|m| m.keys());
        mapping.validate(&contract, inputs, |ty, prop| {
            self.objects
                .get(ty.as_str())
                .and_then(|object| object.get("properties"))
                .and_then(|fields| fields.get(prop.as_str()))
                .and_then(|field| field.pointer("/type/kind"))
                .and_then(Value::as_str)
                == Some("text")
        })
    }

    fn sink(&self, object_type: &str, property: &str) -> Result<LabelSet, String> {
        let row = self.row(object_type)?;
        let own = self.marked(&self.property_markings(object_type, property))?;
        Ok(self.catalog.join(&row, &own))
    }

    fn property_markings(&self, object_type: &str, property: &str) -> BTreeSet<MarkingId> {
        let properties = at(
            self.objects.get(object_type).unwrap_or(&NULL),
            "/properties",
        );
        strings(at(member(properties, property), "/markings"))
            .into_iter()
            .map(MarkingId)
            .chain(
                self.carried
                    .get(object_type)
                    .into_iter()
                    .flat_map(|carried| carried.property(property))
                    .cloned(),
            )
            .collect()
    }

    fn row_markings(&self, object_type: &str) -> BTreeSet<MarkingId> {
        strings(at(
            self.objects.get(object_type).unwrap_or(&NULL),
            "/markings",
        ))
        .into_iter()
        .map(MarkingId)
        .chain(
            self.carried
                .get(object_type)
                .into_iter()
                .flat_map(|carried| &carried.whole)
                .cloned(),
        )
        .collect()
    }

    fn unread_parts(&self, site: &mut Site<'_>) {
        for unread in self.unread.get(site.artifact).into_iter().flatten() {
            site.push(
                codes::DEFINITION_UNREADABLE,
                &format!("{SLOT}/object{}", unread.place),
                format!(
                    "/object{}: the norn.v2 form of {} {}",
                    unread.place, site.artifact, unread.reason
                ),
            );
        }
    }

    fn has_complete_rules(&self, object_type: &str) -> bool {
        self.added
            .get(object_type)
            .is_none_or(AddedRules::is_complete)
    }

    fn undeclared_markings(&self, site: &mut Site<'_>) {
        for (place, marking) in self.undeclared.get(site.artifact).into_iter().flatten() {
            site.push(
                codes::MARKING_UNKNOWN,
                &format!("{SLOT}/object{place}"),
                format!(
                    "/object{place}: the norn.v2 form of {} names the marking {:?}, which no definition declares, so nobody can be given the right to reveal it",
                    site.artifact,
                    marking.as_str()
                ),
            );
        }
    }

    fn unmarked(&self, reader: &str, read: &[(&ObjectTypeName, &str)]) -> Result<(), Unfit> {
        let marked: BTreeSet<String> = read
            .iter()
            .map(|(ty, name)| (ty.as_str(), name))
            .filter(|(ty, name)| {
                !self.row_markings(ty).is_empty() || !self.property_markings(ty, name).is_empty()
            })
            .map(|(ty, name)| format!("{ty}.{name}"))
            .collect();
        if marked.is_empty() {
            return Ok(());
        }
        let marked = marked.into_iter().collect::<Vec<_>>().join(", ");
        Err(Unfit::Marked(format!(
            "{reader} needs unmarked values, but these are marked: {marked}"
        )))
    }

    fn row(&self, object_type: &str) -> Result<LabelSet, String> {
        if !self.objects.contains_key(object_type) {
            return Err(format!(
                "whose object type {object_type} no v2 declaration declares"
            ));
        }
        self.marked(&self.row_markings(object_type))
    }

    fn marked(&self, ids: &BTreeSet<MarkingId>) -> Result<LabelSet, String> {
        self.catalog.label(ids).map_err(|unknown| {
            format!("whose marking {:?} the catalog does not declare", unknown.0)
        })
    }

    fn link_target(&self, from: &ObjectTypeName, link: &LinkId) -> Option<ObjectTypeName> {
        link_target_of(&self.objects, &self.rules, from, link)
    }

    fn stages(
        &self,
        start: &ObjectTypeName,
        path: &ReadPath,
        types: &law_flow::TypesByKind,
    ) -> Option<law_flow::Stages> {
        law_flow::stages(start, &path.hops, types, &|from, link| {
            self.link_target(from, link)
        })
    }

    fn read(&self, aliases: &BTreeMap<String, String>, path: &ReadPath) -> Option<LabelSet> {
        self.read_over(aliases, path, &law_flow::TypesByKind::new())
    }

    fn law_read(&self, aliases: &BTreeMap<String, String>, path: &ReadPath) -> Option<LabelSet> {
        self.read_over(aliases, path, &self.types)
    }

    fn read_over(
        &self,
        aliases: &BTreeMap<String, String>,
        path: &ReadPath,
        types: &law_flow::TypesByKind,
    ) -> Option<LabelSet> {
        let start = ObjectTypeName(aliases.get(&path.alias)?.clone());
        let stages = self.stages(&start, path, types)?;
        let mut label = self.row(start.as_str()).ok()?;
        for reached in stages.iter().flatten() {
            label = self.catalog.join(&label, &self.row(reached.as_str()).ok()?);
        }
        let alone = BTreeSet::from([start]);
        for end in stages.last().unwrap_or(&alone) {
            let own = self.sink(end.as_str(), path.property.as_str()).ok()?;
            label = self.catalog.join(&label, &own);
        }
        Some(label)
    }

    fn schema(
        &self,
        core: &CoreProgram,
        aliases: &BTreeMap<String, String>,
    ) -> BTreeMap<ReadPath, LabelSet> {
        self.labels_of(core, |path| self.read(aliases, path))
    }

    fn law_schema(
        &self,
        core: &CoreProgram,
        aliases: &BTreeMap<String, String>,
    ) -> BTreeMap<ReadPath, LabelSet> {
        self.labels_of(core, |path| self.law_read(aliases, path))
    }

    fn labels_of(
        &self,
        core: &CoreProgram,
        read: impl Fn(&ReadPath) -> Option<LabelSet>,
    ) -> BTreeMap<ReadPath, LabelSet> {
        let mut paths = BTreeSet::new();
        core.each_op(&mut |op| {
            if let Op::Read { path } | Op::Exists { path } = op {
                paths.insert(path.clone());
            }
        });
        paths
            .into_iter()
            .map(|path| {
                let label = read(&path).unwrap_or_else(|| self.every.clone());
                (path, label)
            })
            .collect()
    }
}

impl Site<'_> {
    fn push(&mut self, code: &'static str, pointer: &str, message: String) {
        let severity = crate::codes::severity_of(code).unwrap_or(DiagnosticSeverity::Error);
        self.out.push(Diagnostic {
            code: DiagnosticCode::new(code),
            severity,
            message,
            span: Some(Span::pointer(pointer.to_owned())),
            artifact_id: Some(self.artifact.to_owned()),
            remediation: RemediationHint::Suggested(DiagnosticRemediation::FixDefinition),
            witness: None,
        });
    }

    fn commits(&mut self, action_id: &str, decider: &str, release: &str) {
        self.push(
            codes::IFC_FLOW,
            &format!("{SLOT}/action"),
            format!(
                "{action_id}: whether it commits or refuses depends on {decider}, which the caller observes; make the operations on it total or {release} it first"
            ),
        );
    }

    fn admit(
        &mut self,
        pointer: &str,
        rule: &Value,
        core_env: &CoreEnv,
    ) -> Option<(RulePayloadV3, ProgramFacts)> {
        match admit_rule_cached(rule, core_env) {
            Ok(pair) => Some(pair),
            Err((code, message)) => {
                self.push(code, pointer, message);
                None
            }
        }
    }

    fn admit_self_env(
        &mut self,
        pointer: &str,
        rule: &Value,
    ) -> Option<(RulePayloadV3, ProgramFacts)> {
        let payload = match decode(rule) {
            Ok(payload) => payload,
            Err(error) => {
                self.push(codes::CORE_ADMIT, pointer, error);
                return None;
            }
        };
        let core_env = env(&payload.slice);
        match ProgramFacts::admit_rule(&payload, &core_env) {
            Ok(facts) => Some((payload, facts)),
            Err(refusal) => {
                let code = match &refusal {
                    AdmissionRefusal::Core(error) if error.code == ErrorCode::Overlap => {
                        codes::MATCH_OVERLAP
                    }
                    AdmissionRefusal::Core(_) => codes::CORE_ADMIT,
                };
                self.push(code, pointer, format!("{}: {refusal}", payload.rule_id));
                None
            }
        }
    }

    fn matches(&mut self, pointer: &str, rule_id: &str, facts: &ProgramFacts) {
        let core = facts.admitted().program();
        for (table, report) in facts.admitted().match_reports() {
            let policy = core.tables.get(*table).map(|spec| spec.hit_policy);
            if policy == Some(HitPolicyV3::Unique) && !report.overlaps.is_empty() {
                self.push(
                    codes::MATCH_OVERLAP,
                    pointer,
                    format!(
                        "{rule_id}: arms {:?} of a unique Norn.match both match some value",
                        report.overlaps
                    ),
                );
            }
            if policy == Some(HitPolicyV3::Collect) {
                continue;
            }
            let uncovered = match &report.exhaustiveness {
                Exhaustiveness::Exhaustive => continue,
                Exhaustiveness::Missing { rows } => format!("{} uncovered row(s)", rows.len()),
                Exhaustiveness::TooLarge { bound } => {
                    format!("a scrutinee space over {bound} values")
                }
            };
            self.push(
                codes::MATCH_NON_EXHAUSTIVE,
                pointer,
                format!("{rule_id}: a Norn.match may find no arm ({uncovered}); add a final P.any() arm or cover every value"),
            );
        }
    }
}

pub(crate) fn trigger(rule: &Value) -> String {
    array(at(rule, "/slice"))
        .iter()
        .find(|entry| at(entry, "/key").as_str() == Some("triggerObject"))
        .and_then(|entry| at(entry, "/name").as_str())
        .unwrap_or_default()
        .to_owned()
}

fn aliases(action: &Value) -> BTreeMap<String, String> {
    let entries = array(at(action, "/contract/bindings"))
        .iter()
        .chain(array(at(action, "/slice")));
    entries
        .filter_map(|entry| {
            let name = at(entry, "/name").as_str()?;
            Some((
                name.to_owned(),
                at(entry, "/objectType").as_str()?.to_owned(),
            ))
        })
        .collect()
}

fn approved(core: &CoreProgram, grants: &Grants) -> BTreeMap<String, LabelSet> {
    declassifications(core)
        .into_iter()
        .filter(|rule| {
            law_flow::canonical_declassify_rule(rule)
                .is_some_and(|(marking, _)| granted(grants, marking))
        })
        .map(|rule| (rule, LabelSet::default()))
        .collect()
}

fn grants(rules: &[AccessRule]) -> Grants {
    let mut out = Grants::new();
    for rule in rules {
        let mut revealers = BTreeSet::new();
        let mut markings = Vec::new();
        for condition in &rule.all_of {
            match condition {
                AccessCondition::Role(role) => revealers.extend(role.any_of.iter().cloned()),
                AccessCondition::Marking(marking) => {
                    markings.extend(marking.any_of.iter().map(|id| id.as_str().to_owned()));
                }
                AccessCondition::Rel(_)
                | AccessCondition::Context(_)
                | AccessCondition::Resource(_)
                | AccessCondition::Entitlement(_) => {}
            }
        }
        if revealers.is_empty() {
            continue;
        }
        for marking in markings {
            out.entry(marking)
                .or_default()
                .extend(revealers.iter().cloned());
        }
    }
    out
}

fn covering(marking: &str) -> impl Iterator<Item = &str> {
    marking
        .match_indices('.')
        .filter_map(move |(dot, _)| marking.get(..dot))
        .chain([marking])
}

fn granted(grants: &Grants, marking: &str) -> bool {
    covering(marking).any(|prefix| grants.contains_key(prefix))
}

fn holds(grants: &Grants, marking: &str, role: &str) -> bool {
    covering(marking)
        .filter_map(|prefix| grants.get(prefix))
        .any(|roles| roles.contains(role))
}

pub(crate) fn valid_decision_capability(action: &Value) -> bool {
    let capability = at(action, "/systemParams").get(norn_ir::v2::decision::DECISION_CAPABILITY);
    let basis = action.get("decisionBasis");
    let count = basis
        .and_then(Value::as_str)
        .and_then(norn_ir::v2::decision::DecisionBasis::parse)
        .is_some_and(norn_ir::v2::decision::DecisionBasis::is_count);
    count == action.get("countBinding").is_some()
        && match basis {
            None => capability.is_none(),
            Some(_) => capability == Some(&serde_json::json!({"kind":"bool"})),
        }
}

pub(crate) fn observation_only(action: &Value) -> bool {
    let Some(subject) = at(action, "/contract/bindings/0/name").as_str() else {
        return false;
    };
    action
        .get("inputSchema")
        .is_none_or(|schema| schema.as_object().is_some_and(serde_json::Map::is_empty))
        && programs(action).iter().all(|program| {
            RulePayloadV3::decode(program.rule.clone()).is_ok_and(|rule| {
                rule.program.tables.is_empty()
                    && rule.program.body.lets.iter().all(|entry| match &entry.op {
                        Op::Read { path } => {
                            path.alias == subject
                                && path.hops.is_empty()
                                && path.property.as_str() == "status"
                        }
                        Op::Const { .. } | Op::Bin { .. } | Op::Un { .. } => true,
                        Op::Param { .. }
                        | Op::Exists { .. }
                        | Op::Div { .. }
                        | Op::DateAddMonths { .. }
                        | Op::IntervalsOverlap { .. }
                        | Op::StartsWith { .. }
                        | Op::Take { .. }
                        | Op::Tokens { .. }
                        | Op::DaysBetween { .. }
                        | Op::SecondsBetween { .. }
                        | Op::AddDays { .. }
                        | Op::AddSeconds { .. }
                        | Op::ResolveLocalTimestamp { .. }
                        | Op::ListConcat { .. }
                        | Op::ScaledBinary { .. }
                        | Op::Tally { .. }
                        | Op::ListQuery { .. }
                        | Op::If { .. }
                        | Op::Match { .. }
                        | Op::Fold { .. }
                        | Op::AgreeBy { .. }
                        | Op::Unwrap { .. }
                        | Op::Record { .. }
                        | Op::List { .. }
                        | Op::Field { .. }
                        | Op::Declassify { .. }
                        | Op::Endorse { .. }
                        | Op::ReadSetting { .. } => false,
                    })
            })
        })
}

fn programs(action: &Value) -> Vec<Program<'_>> {
    let base = format!("{SLOT}/action");
    let mut out = Vec::new();
    for (index, write) in array(at(action, "/writes")).iter().enumerate() {
        out.push(Program {
            pointer: format!("{base}/writes/{index}/rule"),
            rule: at(write, "/rule"),
            sink: Sink::Write {
                binding: at(write, "/binding")
                    .as_str()
                    .unwrap_or_default()
                    .to_owned(),
                object_type: at(write, "/objectType")
                    .as_str()
                    .unwrap_or_default()
                    .to_owned(),
                property: at(write, "/property")
                    .as_str()
                    .unwrap_or_default()
                    .to_owned(),
            },
        });
    }
    for (index, guard) in array(at(action, "/preconditions")).iter().enumerate() {
        let code = at(guard, "/refusal")
            .as_str()
            .unwrap_or_default()
            .to_owned();
        out.push(Program {
            pointer: format!("{base}/preconditions/{index}/rule"),
            rule: at(guard, "/rule"),
            sink: Sink::Refusal {
                code: code.clone(),
                member: "when".to_owned(),
            },
        });
        for (field, rule) in at(guard, "/payload").as_object().into_iter().flatten() {
            out.push(Program {
                pointer: format!("{base}/preconditions/{index}/payload/{field}"),
                rule,
                sink: Sink::Refusal {
                    code: code.clone(),
                    member: field.clone(),
                },
            });
        }
    }
    out
}

type AdmitCached = Result<(RulePayloadV3, ProgramFacts), (&'static str, String)>;

fn admit_rule_cached(rule: &Value, core_env: &CoreEnv) -> AdmitCached {
    let payload = decode(rule).map_err(|error| (codes::CORE_ADMIT, error))?;
    match ProgramFacts::admit_rule(&payload, core_env) {
        Ok(facts) => Ok((payload, facts)),
        Err(refusal) => {
            let code = match &refusal {
                AdmissionRefusal::Core(error) if error.code == ErrorCode::Overlap => {
                    codes::MATCH_OVERLAP
                }
                AdmissionRefusal::Core(_) => codes::CORE_ADMIT,
            };
            Err((code, format!("{}: {refusal}", payload.rule_id)))
        }
    }
}

pub(crate) fn decode(rule: &Value) -> Result<RulePayloadV3, String> {
    RulePayloadV3::decode(rule.clone()).map_err(|error| format!("v2 rule does not decode: {error}"))
}

pub(crate) fn env(slice: &[norn_ir::SliceDeclaration]) -> CoreEnv {
    snapshot_env(slice.iter().map(|entry| entry.name.clone()))
}

fn snapshot_env(names: impl Iterator<Item = String>) -> CoreEnv {
    CoreEnv {
        aliases: names.map(|name| (name, ReadSource::Snapshot)).collect(),
        budget: norn_core::fuel::V2_RULE_FUEL,
    }
}

pub(crate) fn extensions(artifacts: &[ArtifactEnvelope]) -> Vec<(&ArtifactEnvelope, Value)> {
    artifacts
        .iter()
        .map(|artifact| (artifact, payload_json(artifact)))
        .filter(|(artifact, payload)| {
            payload.pointer(EXT).is_some()
                || (artifact.kind() == norn_ir::ArtifactKind::Entity
                    && !array(at(payload, "/objectType/invariants")).is_empty())
        })
        .collect()
}

pub(crate) fn payload_json(artifact: &ArtifactEnvelope) -> Value {
    crate::ir_json::object_to_serde_exact(artifact.payload.as_object_map())
}

pub(crate) fn exact(value: Value) -> Value {
    match value {
        Value::Number(number) => {
            if number.is_i64() || number.is_u64() {
                return Value::Number(number);
            }
            if let Some(float) = number.as_f64() {
                if let Some(int) = crate::ir_json::exact_f64_i64(float) {
                    return Value::from(int);
                }
                if float.to_bits() == (-0.0_f64).to_bits() {
                    return Value::from(0_i64);
                }
                if float.trunc().to_bits() != float.to_bits() {
                    return Value::Number(number);
                }
            }
            number
                .to_string()
                .strip_suffix(".0")
                .and_then(|text| text.parse::<i64>().ok())
                .map_or(Value::Number(number), Value::from)
        }
        Value::Array(items) => Value::Array(items.into_iter().map(exact).collect()),
        Value::Object(members) => Value::Object(
            members
                .into_iter()
                .map(|(name, member)| (name, exact(member)))
                .collect(),
        ),
        other @ (Value::Null | Value::Bool(_) | Value::String(_)) => other,
    }
}

static NULL: Value = Value::Null;
static NO_GRANTS: Grants = Grants::new();

pub(crate) fn at<'v>(value: &'v Value, pointer: &str) -> &'v Value {
    value.pointer(pointer).unwrap_or(&NULL)
}

fn member<'v>(value: &'v Value, name: &str) -> &'v Value {
    value.get(name).unwrap_or(&NULL)
}

pub(crate) fn array(value: &Value) -> &[Value] {
    value.as_array().map_or(&[][..], Vec::as_slice)
}

fn strings(value: &Value) -> Vec<String> {
    array(value)
        .iter()
        .filter_map(|item| item.as_str().map(str::to_owned))
        .collect()
}

pub(crate) fn tally_operands(
    list: ValueId,
    filter: Option<&TallyFilter>,
    measure: &TallyMeasure,
) -> Vec<ValueId> {
    let mut operands = vec![list];
    operands.extend(filter.map(|filter| filter.rhs));
    match measure {
        TallyMeasure::Count {} => {}
        TallyMeasure::SumCompare { rhs, .. } => operands.push(*rhs),
    }
    operands
}

fn declassifications(core: &CoreProgram) -> BTreeSet<String> {
    let mut out = BTreeSet::new();
    core.each_op(&mut |op| {
        if let Op::Declassify { rule, .. } = op {
            out.insert(rule.clone());
        }
    });
    out
}

const REFUSAL_CATEGORIES: [&str; 7] = [
    "visibility",
    "permission",
    "precondition",
    "conflict",
    "invalid",
    "limit",
    "internal",
];
const REFUSAL_FIELDS: [&str; 4] = ["code", "category", "message", "payload"];

fn refusal_code<'a>(
    site: &mut Site<'_>,
    item: &'a Value,
    base: &str,
    artifact: &ArtifactEnvelope,
    seen: &mut BTreeSet<&'a str>,
    owners: &mut BTreeMap<(crate::entity_scopes::ScopeKey, &'a str), &'a Value>,
) {
    match item.get("code").and_then(Value::as_str) {
        Some(norn_ir::v2::refusal::SEEN_CHANGED) => site.push(
            codes::CORE_ADMIT,
            &format!("{base}/code"),
            format!(
                "refusal code {:?} is reserved",
                norn_ir::v2::refusal::SEEN_CHANGED
            ),
        ),
        Some(code) if !code.trim().is_empty() && code.trim() == code => {
            let key = (crate::entity_scopes::scope_key(&artifact.scope), code);
            if owners.insert(key, item).is_some_and(|prior| prior != item) {
                site.push(
                    codes::CORE_ADMIT,
                    base,
                    format!("conflicting refusal declarations for {code}"),
                );
            }
            if !seen.insert(code) {
                site.push(
                    codes::CORE_ADMIT,
                    &format!("{base}/code"),
                    format!("duplicate refusal declaration {code:?}"),
                );
            }
        }
        Some(_) | None => site.push(
            codes::CORE_ADMIT,
            &format!("{base}/code"),
            "refusal code must be a non-empty string without outer whitespace".to_owned(),
        ),
    }
}

fn check_refusals<'a>(
    site: &mut Site<'_>,
    ext: &'a Value,
    artifact: &ArtifactEnvelope,
    owners: &mut BTreeMap<(crate::entity_scopes::ScopeKey, &'a str), &'a Value>,
) {
    let Some(raw) = ext.get("refusals") else {
        return;
    };
    let Some(items) = raw.as_array() else {
        site.push(
            codes::CORE_ADMIT,
            &format!("{SLOT}/refusals"),
            "refusals must be an array of refusal declarations".to_owned(),
        );
        return;
    };
    let mut seen = BTreeSet::new();
    for (index, item) in items.iter().enumerate() {
        let base = format!("{SLOT}/refusals/{index}");
        let Some(object) = item.as_object() else {
            site.push(
                codes::CORE_ADMIT,
                &base,
                "each refusal declaration must be an object".to_owned(),
            );
            continue;
        };
        for key in object.keys() {
            if !REFUSAL_FIELDS.contains(&key.as_str()) {
                let escaped = key.replace('~', "~0").replace('/', "~1");
                site.push(
                    codes::CORE_ADMIT,
                    &format!("{base}/{escaped}"),
                    format!("unknown refusal declaration member {key:?}"),
                );
            }
        }
        refusal_code(site, item, &base, artifact, &mut seen, owners);
        match object.get("category").and_then(Value::as_str) {
            Some(category) if REFUSAL_CATEGORIES.contains(&category) => {}
            Some(_) | None => site.push(
                codes::CORE_ADMIT,
                &format!("{base}/category"),
                "refusal category must be a valid norn/refusal@2 category".to_owned(),
            ),
        }
        if let Some(raw_message) = object.get("message") {
            let pointer = format!("{base}/message");
            match raw_message.as_str() {
                Some(text) => {
                    if let Err(error) = norn_ir::v2::refusal::check_refusal_message(text) {
                        site.push(codes::CORE_ADMIT, &pointer, error.to_string());
                    }
                }
                None => site.push(
                    codes::CORE_ADMIT,
                    &pointer,
                    "refusal message must be a plain text string".to_owned(),
                ),
            }
        }
        if let Some(raw_payload) = object.get("payload")
            && (!raw_payload.is_object()
                || serde_json::from_value::<BTreeMap<String, norn_ir::v2::ty::CoreType>>(
                    raw_payload.clone(),
                )
                .is_err())
        {
            site.push(
                codes::CORE_ADMIT,
                &format!("{base}/payload"),
                "refusal payload must be an object of valid CoreType fields".to_owned(),
            );
        }
    }
}
