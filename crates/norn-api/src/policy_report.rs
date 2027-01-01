use std::collections::{BTreeMap, BTreeSet};

use norn_cell::Model;
use norn_checker::carried_markings::{MarkingContracts, StatedElsewhere, StatedIn};
use norn_ir::MarkingId;
use norn_ir::access::{AccessCondition, AccessRule, MARKING_RESOURCE_TYPE, extract_reveal_rules};
use norn_ir::v2::claims::BindingMode;
use norn_ir::v2::core::RulePayloadV3;
use norn_ir::{ActionRoot, ArtifactEnvelope, ArtifactKind};
use norn_kernel::authz::ScopeKey;
use serde::Deserialize as _;
use serde_json::Value;

use super::actions;
use crate::actions::timers::v2_contract;
use crate::authz::ReadCapability;
use crate::declared_reads::{
    DeclaredReads, READ_ACTION, ReadCaller, ReadStage, has_read_or_slice_action,
    read_capability_name,
};
use crate::kernel_set::AccessFinding;

type NamedRule = (String, AccessRule);

struct Probe<'a> {
    model: &'a Model,
    reads: DeclaredReads,
    scope: ScopeKey,
}

pub(crate) fn scopes_reads(artifacts: &[ArtifactEnvelope]) -> bool {
    !actions::scoped_reads(artifacts).is_empty()
}

pub(crate) fn subject_rules(artifacts: &[ArtifactEnvelope]) -> Vec<String> {
    actions::access_policies(artifacts)
        .flat_map(|(_, access)| {
            let policy_id = access.policy_id;
            access
                .rules
                .into_iter()
                .filter(AccessRule::names_subject)
                .map(move |rule| format!("rule {} of {policy_id}", rule.rule_id))
        })
        .collect()
}

pub(crate) fn unapplied_reads(model: &Model, artifacts: &[ArtifactEnvelope]) -> Vec<String> {
    let reads = actions::scoped_reads(artifacts);
    if reads.is_empty() {
        return Vec::new();
    }
    let skips = |bound: &str, limited: &str| {
        bound != limited
            && !model.is_a(bound, limited)
            && model.object_types().any(|object| {
                let object = object.name.as_str();
                model.is_a(object, bound) && model.is_a(object, limited)
            })
    };
    artifacts
        .iter()
        .filter(|artifact| artifact.kind() == ArtifactKind::Action)
        .filter_map(|artifact| {
            crate::kernel_set::json_decode::decode_object_ref::<ActionRoot>(
                artifact.payload.as_object_map(),
            )
            .ok()
        })
        .flat_map(|action| {
            let bindings = v2_contract(&action).map(|contract| contract.bindings);
            bindings
                .into_iter()
                .flatten()
                .filter(|binding| binding.mode != BindingMode::Produce)
                .flat_map(|binding| {
                    let bound = binding.object_type.as_str();
                    reads
                        .iter()
                        .filter(|(limited, _)| skips(bound, limited))
                        .filter_map(|(limited, rules)| {
                            Some(format!(
                                "rule {} limits who can read {limited}, but action {} takes any {bound}, and a {limited} record used as {bound} would skip that rule; put the read rule on {bound}",
                                rules.first()?.rule_id,
                                action.action_id
                            ))
                        })
                        .collect::<Vec<_>>()
                })
                .collect::<Vec<_>>()
        })
        .collect()
}

pub(crate) fn access_report(
    model: &Model,
    artifacts: &[ArtifactEnvelope],
) -> Result<BTreeSet<(AccessFinding, String)>, String> {
    let name = || Some("check".to_owned());
    let probe = Probe {
        model,
        reads: DeclaredReads::compile_model(model, artifacts)?,
        scope: ScopeKey {
            org: "check".to_owned(),
            tenant: name(),
            workspace: name(),
            environment: name(),
            business_unit: name(),
        },
    };
    let grants = probe.unusable_grants(&actions::unconfined_rules(model, artifacts));
    let reads = probe.reads_of_every_record(artifacts);
    let links = probe.unchecked_links(artifacts)?;
    let named = |finding, found: Vec<String>| found.into_iter().map(move |text| (finding, text));
    Ok(named(AccessFinding::UnusableGrant, grants)
        .chain(named(AccessFinding::ReadsEveryRecord, reads))
        .chain(named(AccessFinding::UncheckedLink, links))
        .collect())
}

fn field_of(object_type: &str, property: Option<&str>) -> String {
    property.map_or_else(
        || object_type.to_owned(),
        |property| format!("{object_type}.{property}"),
    )
}

fn may_reveal(rule: &AccessRule, role: &str, marking: &MarkingId) -> bool {
    let named = rule.resource_type.as_str();
    let on_markings = named == MARKING_RESOURCE_TYPE
        && rule
            .all_of
            .iter()
            .any(|condition| matches!(condition, AccessCondition::Marking(_)));
    (on_markings || named == marking.as_str() || named == "*")
        && rule.all_of.iter().all(|condition| match condition {
            AccessCondition::Role(roles) => roles.any_of.iter().any(|held| held == role),
            AccessCondition::Marking(markings) => markings.any_of.contains(marking),
            AccessCondition::Resource(_)
            | AccessCondition::Rel(_)
            | AccessCondition::Context(_)
            | AccessCondition::Entitlement(_) => false,
        })
}

struct User {
    name: String,
    texts: BTreeSet<String>,
}

fn texts(value: &Value, found: &mut BTreeSet<String>) {
    match value {
        Value::String(text) => {
            found.insert(text.clone());
        }
        Value::Array(items) => items.iter().for_each(|item| texts(item, found)),
        Value::Object(fields) => {
            for (name, item) in fields {
                found.insert(name.clone());
                texts(item, found);
            }
        }
        Value::Null | Value::Bool(_) | Value::Number(_) => {}
    }
}

#[derive(Default)]
struct Users {
    users: Vec<User>,
    links: BTreeMap<String, BTreeSet<String>>,
}

impl Users {
    fn of(artifacts: &[ArtifactEnvelope]) -> Result<Self, String> {
        let mut found = Self::default();
        for artifact in artifacts {
            let payload = serde_json::to_value(artifact.payload.to_json_value())
                .map_err(|error| format!("{}: {error}", artifact.artifact_id))?;
            if artifact.kind() == ArtifactKind::Action {
                found.add("action", payload.get("actionId"), &payload);
            }
            let items = |place: &str| {
                let items = payload.pointer(place).and_then(Value::as_array);
                items.into_iter().flatten()
            };
            for view in items("/extensions/norn.v2~11.0.0/views") {
                found.add("view", view.get("viewId"), view);
            }
            for link in items("/objectType/links").chain(items("/interface/links")) {
                if let (Some(id), Some(target)) = (
                    link.get("id").and_then(Value::as_str),
                    link.get("target").and_then(Value::as_str),
                ) {
                    let targets = found.links.entry(id.to_owned()).or_default();
                    targets.insert(target.to_owned());
                }
            }
        }
        Ok(found)
    }

    fn add(&mut self, kind: &str, id: Option<&Value>, value: &Value) {
        let id = id.and_then(Value::as_str).unwrap_or("without an id");
        let mut found = BTreeSet::new();
        texts(value, &mut found);
        self.users.push(User {
            name: format!("{kind} {id}"),
            texts: found,
        });
    }

    fn of_field(&self, kinds: &BTreeSet<&str>, property: Option<&str>) -> String {
        let reaches = |text: &String| {
            kinds.contains(text.as_str())
                || self
                    .links
                    .get(text)
                    .is_some_and(|targets| targets.iter().any(|to| kinds.contains(to.as_str())))
        };
        let using = self.users.iter().filter(|user| {
            property.is_none_or(|property| user.texts.contains(property))
                && user.texts.iter().any(reaches)
        });
        listed(using.map(|user| user.name.as_str()), ", ")
    }
}

fn because(object_type: &str, found: &StatedElsewhere) -> String {
    let owner = found.owner.as_str();
    let place = field_of(owner, found.property.as_deref());
    match (&found.stated, owner == object_type) {
        (StatedIn::ObjectType, true) => "its objectType says so".to_owned(),
        (StatedIn::ObjectForm, true) => "its norn.v2 form says so".to_owned(),
        (StatedIn::SharedType(shared), true) => {
            format!("the shared property type {shared} is")
        }
        (StatedIn::ObjectType, false) => format!("{place} is"),
        (StatedIn::ObjectForm, false) => format!("the norn.v2 form of {place} is"),
        (StatedIn::SharedType(shared), false) => {
            format!("{place} uses the shared property type {shared}")
        }
        (StatedIn::Extension, _) => format!("an extension of {owner} says so"),
    }
}

fn stated_links(
    artifacts: &[ArtifactEnvelope],
) -> Result<BTreeSet<(String, String, String)>, String> {
    let mut found = BTreeSet::new();
    for artifact in artifacts
        .iter()
        .filter(|artifact| artifact.kind() == ArtifactKind::Entity)
    {
        let payload = serde_json::to_value(artifact.payload.to_json_value())
            .map_err(|error| format!("{}: {error}", artifact.artifact_id))?;
        for (place, named) in [
            ("/objectType", "name"),
            ("/objectTypeExtension", "target"),
            ("/interface", "name"),
            ("/extensions/norn.v2~11.0.0/object", "name"),
        ] {
            let Some(owner) = payload.pointer(place) else {
                continue;
            };
            let Some(name) = owner.get(named).and_then(Value::as_str) else {
                continue;
            };
            let mut link = |id: Option<&str>, link: &Value| {
                if let (Some(id), Some(target)) = (id, link.get("target").and_then(Value::as_str)) {
                    found.insert((name.to_owned(), id.to_owned(), target.to_owned()));
                }
            };
            match owner.get("links") {
                Some(Value::Array(items)) => {
                    for item in items {
                        link(item.get("id").and_then(Value::as_str), item);
                    }
                }
                Some(Value::Object(items)) => {
                    for (id, item) in items {
                        link(Some(id), item);
                    }
                }
                Some(Value::Null | Value::Bool(_) | Value::Number(_) | Value::String(_)) | None => {
                }
            }
        }
    }
    Ok(found)
}

pub(crate) fn marked_links(artifacts: &[ArtifactEnvelope]) -> Result<Vec<String>, String> {
    let contracts = MarkingContracts::of_artifacts(artifacts)?;
    let links = stated_links(artifacts)?;
    let mut found = Vec::new();
    for object_type in contracts.object_types() {
        let markings = contracts.carried_by(object_type).whole;
        let kinds = contracts.kinds(object_type);
        let touching: BTreeSet<String> = links
            .iter()
            .filter(|(owner, _, target)| {
                kinds.contains(owner.as_str()) || kinds.contains(target.as_str())
            })
            .map(|(owner, id, _)| format!("{owner}.{id}"))
            .collect();
        if markings.is_empty() || touching.is_empty() {
            continue;
        }
        found.push(format!(
            "{object_type} is marked {} as a whole and has links: {}. An action that makes or changes one of these links can be refused",
            listed(markings.iter().map(MarkingId::as_str), ", "),
            listed(touching.iter().map(String::as_str), ", ")
        ));
    }
    Ok(found)
}

pub(crate) fn inherited_markings(artifacts: &[ArtifactEnvelope]) -> Result<Vec<String>, String> {
    let contracts = MarkingContracts::of_artifacts(artifacts)?;
    let reveals =
        extract_reveal_rules(artifacts).map_err(|(policy, error)| format!("{policy}: {error}"))?;
    let users = Users::of(artifacts)?;
    let reads: Vec<AccessRule> = actions::access_policies(artifacts)
        .flat_map(|(_, access)| access.rules)
        .filter(|rule| has_read_or_slice_action(&rule.actions))
        .collect();
    let mut found = Vec::new();
    for object_type in contracts.object_types() {
        let kinds = contracts.kinds(object_type);
        let readers: BTreeSet<&str> = reads
            .iter()
            .filter(|rule| kinds.contains(rule.resource_type.as_str()))
            .flat_map(AccessRule::roles)
            .collect();
        let mut places: BTreeMap<(Option<String>, MarkingId), Vec<String>> = BTreeMap::new();
        for carried in contracts.stated_elsewhere(object_type) {
            let reason = because(object_type, &carried);
            let place = (carried.property, carried.marking);
            places.entry(place).or_default().push(reason);
        }
        for ((property, marking), reasons) in &places {
            let blind = readers.iter().copied().filter(|role| {
                !reveals
                    .iter()
                    .any(|(_, rule)| may_reveal(rule, role, marking))
            });
            let blind = listed(blind, ", ");
            let using = users.of_field(&kinds, property.as_deref());
            if blind.is_empty() && !readers.is_empty() && using.is_empty() {
                continue;
            }
            let who = if blind.is_empty() {
                format!("Anyone without the right to reveal {}", marking.as_str())
            } else {
                blind
            };
            let lost = if property.is_some() {
                "reads the record without this field"
            } else {
                "can see none of its records"
            };
            let mut line = format!(
                "{} is marked {}, because {}. {who} {lost}",
                field_of(object_type, property.as_deref()),
                marking.as_str(),
                listed(reasons.iter().map(String::as_str), ", and ")
            );
            if !using.is_empty() {
                line.push_str(". Used by ");
                line.push_str(&using);
            }
            found.push(line);
        }
    }
    Ok(found)
}

fn core_rules(value: &Value, found: &mut Vec<RulePayloadV3>) -> Result<(), String> {
    match value {
        Value::Object(fields)
            if fields.contains_key("ruleVersion") && fields.contains_key("program") =>
        {
            found.push(RulePayloadV3::deserialize(value).map_err(|error| error.to_string())?);
            Ok(())
        }
        Value::Object(fields) => fields.values().try_for_each(|item| core_rules(item, found)),
        Value::Array(items) => items.iter().try_for_each(|item| core_rules(item, found)),
        Value::Null | Value::Bool(_) | Value::Number(_) | Value::String(_) => Ok(()),
    }
}

fn listed<'a>(items: impl IntoIterator<Item = &'a str>, joint: &str) -> String {
    let mut seen = BTreeSet::new();
    items
        .into_iter()
        .filter(|item| seen.insert(*item))
        .collect::<Vec<_>>()
        .join(joint)
}

fn limited_fields(rule: &AccessRule) -> impl Iterator<Item = &str> {
    rule.all_of.iter().filter_map(|condition| match condition {
        AccessCondition::Resource(resource) => Some(resource.name.as_str()),
        AccessCondition::Role(_)
        | AccessCondition::Rel(_)
        | AccessCondition::Context(_)
        | AccessCondition::Marking(_)
        | AccessCondition::Entitlement(_) => None,
    })
}

impl Probe<'_> {
    fn permits(&self, slice: bool, role: &str, object_type: &str, stage: ReadStage<'_>) -> bool {
        let (roles, attributes) = ([role.to_owned()], BTreeMap::new());
        let caller = ReadCaller {
            subject_id: "check",
            roles: &roles,
            actor_kind: "user",
            attributes: &attributes,
            verified: true,
        };
        let target = (object_type, object_type, &self.scope);
        let capability = read_capability_name(ReadCapability::Values);
        if slice {
            self.reads
                .permits_slice(&caller, Some(&self.scope), target, capability, stage)
        } else {
            self.reads
                .permits(&caller, Some(&self.scope), target, capability, stage)
        }
    }

    fn unusable_grants(&self, rules: &[NamedRule]) -> Vec<String> {
        let mut found = Vec::new();
        for (policy_id, rule) in rules {
            let object_type = rule.resource_type.as_str();
            if !self.reads.is_caller_scoped(object_type) {
                continue;
            }
            for role in rule.roles() {
                if !self.permits(true, role, object_type, ReadStage::Collection) {
                    found.push(format!(
                        "rule {} of {policy_id} lets role {role:?} run {} on {object_type}, and role {role:?} can read none of its records, so it can change none of them unless the person also holds a role that reads them",
                        rule.rule_id,
                        rule.actions.join(", ")
                    ));
                }
            }
        }
        found
    }

    fn within(&self, object_type: &str, ancestor: &str) -> bool {
        object_type == ancestor || self.model.is_a(object_type, ancestor)
    }

    fn link_target(&self, source: &str, link: &str) -> Option<&str> {
        self.model
            .object_types()
            .filter(|object| self.within(source, object.name.as_str()))
            .flat_map(|object| &object.links)
            .find(|found| found.id.as_str() == link)
            .map(|found| found.target.as_str())
    }

    fn is_limited(&self, target: &str) -> bool {
        self.model.object_types().any(|object| {
            let object = object.name.as_str();
            self.within(object, target) && self.reads.is_caller_scoped(object)
        })
    }

    fn unchecked_links(&self, artifacts: &[ArtifactEnvelope]) -> Result<Vec<String>, String> {
        let mut found = Vec::new();
        for artifact in artifacts {
            if !matches!(
                artifact.kind(),
                ArtifactKind::Action | ArtifactKind::Entity | ArtifactKind::Law
            ) {
                continue;
            }
            let payload = serde_json::to_value(artifact.payload.to_json_value())
                .map_err(|error| error.to_string())?;
            let mut rules = Vec::new();
            core_rules(&payload, &mut rules)
                .map_err(|error| format!("{}: {error}", artifact.artifact_id))?;
            for rule in &rules {
                for path in rule.program.read_paths() {
                    let mut at = rule
                        .slice
                        .iter()
                        .find(|entry| entry.name == path.alias)
                        .map(|entry| entry.object_type.as_str());
                    for hop in &path.hops {
                        at = at.and_then(|source| self.link_target(source, hop.as_str()));
                        let Some(target) = at.filter(|target| self.is_limited(target)) else {
                            continue;
                        };
                        found.push(format!(
                            "rule {} of {} follows link {:?} into {target}, whose records are limited for some roles, and does not check that the caller can read that record. Its result can show something about a record the caller cannot see",
                            rule.rule_id,
                            artifact.artifact_id,
                            hop.as_str()
                        ));
                    }
                }
            }
        }
        Ok(found)
    }

    fn sees_every(&self, role: &str, object_type: &str) -> bool {
        self.model.object_types().any(|concrete| {
            let concrete = concrete.name.as_str();
            self.within(concrete, object_type)
                && self.reads.is_caller_scoped(concrete)
                && self.permits(false, role, concrete, ReadStage::Row(&BTreeMap::new()))
        })
    }

    fn reads_of_every_record(&self, artifacts: &[ArtifactEnvelope]) -> Vec<String> {
        let (limits, plain): (Vec<NamedRule>, Vec<NamedRule>) = actions::access_policies(artifacts)
            .flat_map(|(_, access)| {
                let policy_id = access.policy_id;
                access
                    .rules
                    .into_iter()
                    .map(move |rule| (policy_id.clone(), rule))
            })
            .filter(|(_, rule)| has_read_or_slice_action(&rule.actions))
            .partition(|(_, rule)| rule.scopes_rows());
        let mut found = Vec::new();
        for (policy_id, rule) in &plain {
            if !rule.actions.iter().any(|action| action == READ_ACTION) {
                continue;
            }
            let wide = rule.resource_type.as_str();
            let mut limited: BTreeMap<&str, Vec<&NamedRule>> = BTreeMap::new();
            for limit in &limits {
                let narrow = limit.1.resource_type.as_str();
                if self.within(wide, narrow) {
                    limited.entry(wide).or_default().push(limit);
                } else if self.within(narrow, wide) {
                    limited.entry(narrow).or_default().push(limit);
                }
            }
            for (object_type, limits) in limited {
                let fields = listed(
                    limits.iter().flat_map(|(_, limit)| limited_fields(limit)),
                    " and ",
                );
                let every = if fields.is_empty() { "record" } else { &fields };
                let sources: Vec<String> = limits
                    .iter()
                    .map(|(policy, limit)| {
                        let roles = listed(limit.roles(), ", ");
                        format!("rule {} of {policy} limits {roles}", limit.rule_id)
                    })
                    .collect();
                for role in rule
                    .roles()
                    .filter(|role| self.sees_every(role, object_type))
                {
                    found.push(format!(
                        "{role} can see every {every} of {object_type}: rule {} of {policy_id} has no condition on the record, while {}",
                        rule.rule_id,
                        sources.join(", ")
                    ));
                }
            }
        }
        found
    }
}
